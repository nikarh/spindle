//! Spindle's host agent: runs smartctl and btrfs scrubs for the Spindle server, and nothing else.
//!
//! It answers `io.spindle.Agent` calls (Varlink) on a unix socket. It keeps no state but the scrubs it runs: the
//! server, which holds the history, the schedule and the UI, runs unprivileged and asks it.

mod command;
mod log;
mod peer;
mod power;
mod service;
mod system;

use std::io::{BufReader, Write as _};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use spindle_varlink::wire::{self, Call};

use crate::peer::Peer;
use crate::service::Service;
use crate::system::Paths;

/// Connections served at once; more are closed at once.
const MAX_CONNECTIONS: usize = 16;
/// How long a connection may sit idle between calls.
const IDLE: Duration = Duration::from_mins(5);

const HELP: &str = "spindle-agent: runs smartctl and btrfs scrubs for the Spindle server

Usage: spindle-agent [options]

  --socket PATH        The socket to listen on (/run/spindle/agent.sock). Its directory's group may call.
  --smartctl PATH      smartctl (from PATH)
  --btrfs PATH         btrfs (from PATH)
  --sysfs PATH         sysfs (/sys)
  --mountinfo PATH     mountinfo (/proc/self/mountinfo)
  --dev PATH           Device nodes (/dev)
  --btrfs-status PATH  btrfs-progs' scrub status files (/var/lib/btrfs)
  --kmsg PATH          The kernel's log (/dev/kmsg)
";

struct Args {
    socket: PathBuf,
    paths: Paths,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        socket: PathBuf::from("/run/spindle/agent.sock"),
        paths: Paths::default(),
    };
    let mut it = std::env::args_os().skip(1);
    while let Some(flag) = it.next() {
        let flag = flag.to_string_lossy().into_owned();
        if flag == "--help" || flag == "-h" {
            let _ = std::io::stdout().write_all(HELP.as_bytes());
            return Ok(None);
        }
        if flag == "--version" {
            let _ = writeln!(std::io::stdout(), "spindle-agent {}", service::version());
            return Ok(None);
        }
        let value = it
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--socket" => args.socket = value,
            "--smartctl" => args.paths.smartctl = value,
            "--btrfs" => args.paths.btrfs = value,
            "--sysfs" => args.paths.sysfs = value,
            "--mountinfo" => args.paths.mountinfo = value,
            "--dev" => args.paths.dev = value,
            "--btrfs-status" => args.paths.status_dir = value,
            "--kmsg" => args.paths.kmsg = value,
            _ => return Err(format!("unknown option {flag} (see --help)")),
        }
    }
    Ok(Some(args))
}

/// Listens on `path`, replacing a socket left from before. The socket is `0660`: its group is its directory's, when
/// that directory is setgid.
fn listen(path: &Path) -> Result<UnixListener, String> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if !meta.file_type().is_socket() {
            return Err(format!("{} exists and isn't a socket", path.display()));
        }
        std::fs::remove_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let listener = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(listener)
}

/// Tells systemd the agent is ready (`Type=notify`), when it runs under systemd.
fn notify_ready() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let path = path.to_string_lossy().into_owned();
    let address = match path.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name.as_bytes()),
        None => SocketAddr::from_pathname(&path),
    };
    let sent =
        address.and_then(|a| UnixDatagram::unbound().and_then(|s| s.send_to_addr(b"READY=1", &a)));
    if let Err(e) = sent {
        log::warn(&format!("Telling systemd the agent is ready failed: {e}"));
    }
}

/// Serves one connection: calls, one after another, until the peer closes it.
fn serve(service: &Service, stream: &UnixStream, peer: &Peer) {
    let _ = stream.set_read_timeout(Some(IDLE));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    loop {
        let bytes = match wire::read_message(&mut reader, wire::MAX_CALL) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => return,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    log::warn(&format!("uid {} (pid {}): {e}", peer.uid, peer.pid));
                }
                return;
            }
        };
        let answer = match serde_json::from_slice::<Call>(&bytes) {
            Ok(call) => service.handle(&call, peer),
            Err(e) => Some(service::not_a_call(&e)),
        };
        if let Some(answer) = answer
            && wire::write_message(&mut writer, &answer).is_err()
        {
            return;
        }
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            log::error(&e);
            return ExitCode::from(2);
        }
    };
    let listener = match listen(&args.socket) {
        Ok(listener) => listener,
        Err(e) => {
            log::error(&format!("Can't listen: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let own_uid = std::fs::metadata("/proc/self").map_or(0, |m| m.uid());
    let socket_gid = std::fs::metadata(&args.socket).map_or(0, |m| m.gid());
    let service = Arc::new(Service::new(args.paths));
    let open = Arc::new(AtomicUsize::new(0));
    log::info(&format!(
        "Listening on {} (group {socket_gid})",
        args.socket.display()
    ));
    notify_ready();
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(e) => {
                // Out of file descriptors and such: wait a little and go on.
                log::warn(&format!("Accepting a connection failed: {e}"));
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        let peer = match Peer::of(stream.as_fd()) {
            Ok(peer) if peer.admitted(own_uid, socket_gid) => peer,
            Ok(peer) => {
                log::warn(&format!(
                    "Refused uid {} gid {} groups {:?} (pid {}): neither root, the agent's user, nor in group {socket_gid}",
                    peer.uid, peer.gid, peer.groups, peer.pid
                ));
                continue;
            }
            Err(e) => {
                log::warn(&format!("Refused a connection whose peer is unknown: {e}"));
                continue;
            }
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            log::warn(&format!(
                "Refused uid {} (pid {}): {MAX_CONNECTIONS} connections are open",
                peer.uid, peer.pid
            ));
            continue;
        }
        let service = Arc::clone(&service);
        let open = Arc::clone(&open);
        std::thread::spawn(move || {
            serve(&service, &stream, &peer);
            open.fetch_sub(1, Ordering::SeqCst);
        });
    }
    ExitCode::SUCCESS
}

//! The agent's calls: `io.spindle.Agent`, and `org.varlink.service` for introspection (`varlinkctl introspect`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{Map, Value, json};
use spindle_varlink::agent::{
    self, AgentError, Disk, Empty, Exit, Inventory, Method, Output, PowerStates, ScrubState,
    Status, TestKind,
};
use spindle_varlink::wire::{self, Call, Reply};

use crate::peer::Peer;
use crate::system::Paths;

/// How long smartctl gets: a disk that spins up first may take a while.
const SMARTCTL_TIMEOUT: Duration = Duration::from_mins(2);

const SERVICE_DESCRIPTION: &str = "# The Varlink service interface
interface org.varlink.service

method GetInfo() -> (
  vendor: string,
  product: string,
  version: string,
  url: string,
  interfaces: []string
)

method GetInterfaceDescription(interface: string) -> (description: string)

error InterfaceNotFound (interface: string)
error MethodNotFound (method: string)
error MethodNotImplemented (method: string)
error InvalidParameter (parameter: string)
error PermissionDenied ()
error ExpectedMore ()
";

struct Running {
    child: Child,
    /// Where its stderr goes: a file, not a pipe, so it outlives the agent (see `start_scrub`).
    log: PathBuf,
}

/// The scrubs the agent runs, one per filesystem (the server decides what may run together), and how the last of
/// each filesystem ended.
#[derive(Default)]
struct Scrubs {
    running: HashMap<String, Running>,
    exited: HashMap<String, Exit>,
}

impl Scrubs {
    /// Notes the end of every running scrub that has ended.
    fn reap(&mut self) {
        let mut ended = Vec::new();
        for (fsid, running) in &mut self.running {
            match running.child.try_wait() {
                Ok(Some(status)) => ended.push((fsid.clone(), status)),
                Ok(None) => {}
                Err(e) => crate::log::warn(&format!("Waiting for the scrub of {fsid}: {e}")),
            }
        }
        for (fsid, status) in ended {
            let Some(running) = self.running.remove(&fsid) else {
                continue;
            };
            let stderr = std::fs::read_to_string(&running.log).unwrap_or_default();
            let _ = std::fs::remove_file(&running.log);
            let message = match without_noise(&stderr).trim() {
                "" => status.to_string(),
                text => text.to_owned(),
            };
            crate::log::info(&format!(
                "The scrub of {fsid} ended: {}",
                message.lines().last().unwrap_or_default()
            ));
            self.exited.insert(
                fsid,
                Exit {
                    success: status.success(),
                    message,
                },
            );
        }
    }
}

/// btrfs-progs' output without its warnings about the scrub throughput limit: it sets and resets the limit in sysfs,
/// which only root may write, and says so on every scrub the agent's user runs. No limit is set, so nothing is lost.
fn without_noise(stderr: &str) -> String {
    stderr
        .lines()
        .filter(|line| !(line.starts_with("WARNING:") && line.contains("scrub throughput limit")))
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct Service {
    pub paths: Paths,
    scrubs: Mutex<Scrubs>,
}

fn reply<T: serde::Serialize>(result: Result<T, AgentError>) -> Reply {
    match result {
        Ok(parameters) => Reply::ok(parameters),
        Err(e) => agent::error_reply(&e),
    }
}

impl Service {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            scrubs: Mutex::default(),
        }
    }

    fn scrubs(&self) -> std::sync::MutexGuard<'_, Scrubs> {
        self.scrubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Answers a call (`None` when it wanted no answer).
    pub fn handle(&self, call: &Call, peer: &Peer) -> Option<Reply> {
        let answer = if call.upgrade {
            Reply::error(wire::INVALID_PARAMETER, json!({"parameter": "upgrade"}))
        } else {
            self.dispatch(call, peer)
        };
        (!call.oneway).then_some(answer)
    }

    fn dispatch(&self, call: &Call, peer: &Peer) -> Reply {
        match call.method.as_str() {
            "org.varlink.service.GetInfo" => {
                return Reply::ok(json!({
                    "vendor": "Spindle",
                    "product": "spindle-agent",
                    "version": version(),
                    "url": env!("CARGO_PKG_REPOSITORY"),
                    "interfaces": ["org.varlink.service", agent::INTERFACE],
                }));
            }
            "org.varlink.service.GetInterfaceDescription" => {
                return match call.parameters.get("interface").and_then(Value::as_str) {
                    Some("org.varlink.service") => {
                        Reply::ok(json!({"description": SERVICE_DESCRIPTION}))
                    }
                    Some(agent::INTERFACE) => Reply::ok(json!({"description": agent::DESCRIPTION})),
                    Some(other) => {
                        Reply::error(wire::INTERFACE_NOT_FOUND, json!({"interface": other}))
                    }
                    None => {
                        Reply::error(wire::INVALID_PARAMETER, json!({"parameter": "interface"}))
                    }
                };
            }
            name if !Method::NAMES.contains(&name) => {
                return match name.rsplit_once('.') {
                    Some((interface, _))
                        if interface == agent::INTERFACE || interface == "org.varlink.service" =>
                    {
                        Reply::error(wire::METHOD_NOT_FOUND, json!({"method": name}))
                    }
                    _ => Reply::error(
                        wire::INTERFACE_NOT_FOUND,
                        json!({"interface": name.rsplit_once('.').map_or(name, |(i, _)| i)}),
                    ),
                };
            }
            _ => {}
        }
        let method = match Method::from_call(call) {
            Ok(method) => method,
            Err(e) => return Reply::error(wire::INVALID_PARAMETER, json!({"parameter": e})),
        };
        match method {
            Method::Inventory {} => Reply::ok(Inventory {
                disks: self.paths.disks(),
                filesystems: self.paths.filesystems(),
                host: hostname(),
            }),
            Method::ReadSmart { disk, wake } => reply(
                self.disk(&disk)
                    .and_then(|disk| {
                        let args: &[&str] = if wake {
                            &["-x"]
                        } else {
                            &["-x", "-n", "standby"]
                        };
                        self.smartctl(&disk, args)
                    })
                    .map(|output| Output { output }),
            ),
            Method::ReadProgress { disk } => reply(
                self.disk(&disk)
                    .and_then(|disk| {
                        self.smartctl(&disk, &["-n", "standby", "-c", "-l", "selective"])
                    })
                    .map(|output| Output { output }),
            ),
            Method::PowerStates {} => Reply::ok(PowerStates {
                disks: self.paths.power_states(),
            }),
            Method::StartTest {
                disk,
                kind,
                first,
                last,
            } => reply(
                self.start_test(&disk, kind, first.zip(last), peer)
                    .map(|output| Output { output }),
            ),
            Method::AbortTest { disk } => {
                let result = self.disk(&disk).and_then(|disk| {
                    crate::log::info(&format!("{}: abort self-test of {}", who(peer), disk.name));
                    self.smartctl(&disk, &["-X"])
                });
                reply(result.map(|output| Output { output }))
            }
            Method::StartScrub { fsid, resume } => {
                reply(self.start_scrub(&fsid, resume, peer).map(|()| Empty {}))
            }
            Method::CancelScrub { fsid } => {
                reply(self.cancel_scrub(&fsid, peer).map(|()| Empty {}))
            }
            Method::ScrubStatus { fsid } => {
                reply(self.scrub_status(&fsid).map(|state| Status { state }))
            }
        }
    }

    fn start_test(
        &self,
        disk: &str,
        kind: TestKind,
        range: Option<(i64, i64)>,
        peer: &Peer,
    ) -> Result<String, AgentError> {
        let disk = self.disk(disk)?;
        let test = match (kind, range) {
            (TestKind::Short, None) => "short".to_owned(),
            (TestKind::Long, None) => "long".to_owned(),
            (TestKind::Conveyance, None) => "conveyance".to_owned(),
            (TestKind::Selective, Some((first, last)))
                if 0 <= first && first <= last && last < disk.sectors =>
            {
                format!("select,{first}-{last}")
            }
            (TestKind::Selective, Some((first, last))) => {
                return Err(AgentError::InvalidRange {
                    first,
                    last,
                    sectors: disk.sectors,
                });
            }
            _ => {
                return Err(AgentError::failed(
                    "a selective test takes first and last, and only it does",
                ));
            }
        };
        crate::log::info(&format!("{}: self-test {test} of {}", who(peer), disk.name));
        self.smartctl(&disk, &["-t", &test])
    }

    fn disk(&self, name: &str) -> Result<Disk, AgentError> {
        self.paths
            .disk(name)
            .ok_or_else(|| AgentError::UnknownDisk {
                disk: name.to_owned(),
            })
    }

    /// Runs smartctl on a disk and passes on its JSON answer: its exit status is a bit mask of findings, not
    /// failure, and the answer says what happened.
    fn smartctl(&self, disk: &Disk, args: &[&str]) -> Result<String, AgentError> {
        let device = self.paths.device(disk);
        let device = device.to_string_lossy();
        let mut all = vec!["--json=c"];
        all.extend_from_slice(args);
        all.push(&device);
        let out = crate::command::run(&self.paths.smartctl, &all, SMARTCTL_TIMEOUT)
            .map_err(|e| AgentError::failed(e.to_string()))?;
        if out.stdout.trim().is_empty() {
            return Err(AgentError::failed(format!(
                "smartctl gave no answer ({}): {}",
                out.status,
                out.stderr.trim()
            )));
        }
        Ok(out.stdout)
    }

    fn filesystem(&self, fsid: &str) -> Result<String, AgentError> {
        if !self.paths.knows(fsid) {
            return Err(AgentError::UnknownFilesystem {
                fsid: fsid.to_owned(),
            });
        }
        self.paths
            .mountpoint_of(fsid)
            .map(|m| m.to_string_lossy().into_owned())
            .ok_or_else(|| AgentError::NotMounted {
                fsid: fsid.to_owned(),
            })
    }

    fn start_scrub(&self, fsid: &str, resume: bool, peer: &Peer) -> Result<(), AgentError> {
        let mountpoint = self.filesystem(fsid)?;
        {
            let mut scrubs = self.scrubs();
            scrubs.reap();
            if scrubs.running.contains_key(fsid) {
                return Err(AgentError::Busy {
                    reason: format!("the agent is scrubbing {fsid} already"),
                });
            }
            // One the agent started before it restarted, or something else's.
            if self.paths.kernel_scrub(fsid).is_some() {
                return Err(AgentError::Busy {
                    reason: format!("btrfs is scrubbing {mountpoint} already"),
                });
            }
            let verb = if resume { "resume" } else { "start" };
            crate::log::info(&format!(
                "{}: scrub {verb} {mountpoint} ({fsid})",
                who(peer)
            ));
            // `btrfs scrub` outlives the agent (the unit stops the agent alone): a restart leaves the scrub running and
            // recorded, and the server goes on following it. So its stderr goes to a file, which no restart breaks.
            let log = self
                .paths
                .status_dir
                .join(format!("spindle.scrub.{fsid}.log"));
            let stderr = std::fs::File::create(&log)
                .map_err(|e| AgentError::failed(format!("{}: {e}", log.display())))?;
            let child = Command::new(&self.paths.btrfs)
                .args(["scrub", verb, "-B", "-d", &mountpoint])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(stderr)
                .spawn()
                .map_err(|e| {
                    AgentError::failed(format!("running {}: {e}", self.paths.btrfs.display()))
                })?;
            scrubs.exited.remove(fsid);
            scrubs
                .running
                .insert(fsid.to_owned(), Running { child, log });
        }
        // btrfs refuses at once what it won't do (a scrub already running, nothing to resume): say so.
        std::thread::sleep(Duration::from_secs(1));
        let mut scrubs = self.scrubs();
        scrubs.reap();
        match scrubs.exited.get(fsid) {
            Some(exit) if !exit.success => Err(AgentError::failed(exit.message.clone())),
            _ => Ok(()),
        }
    }

    fn cancel_scrub(&self, fsid: &str, peer: &Peer) -> Result<(), AgentError> {
        let mountpoint = self.filesystem(fsid)?;
        crate::log::info(&format!(
            "{}: scrub cancel {mountpoint} ({fsid})",
            who(peer)
        ));
        let out = crate::command::run(
            &self.paths.btrfs,
            &["scrub", "cancel", &mountpoint],
            Duration::from_secs(60),
        )
        .map_err(|e| AgentError::failed(e.to_string()))?;
        if !out.status.success() {
            return Err(AgentError::failed(out.stderr.trim().to_owned()));
        }
        // The scrub's own process ends shortly after.
        for _ in 0..50 {
            let mut scrubs = self.scrubs();
            scrubs.reap();
            if !scrubs.running.contains_key(fsid) {
                break;
            }
            drop(scrubs);
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn scrub_status(&self, fsid: &str) -> Result<ScrubState, AgentError> {
        if !self.paths.knows(fsid) {
            return Err(AgentError::UnknownFilesystem {
                fsid: fsid.to_owned(),
            });
        }
        let kernel = self.paths.kernel_scrub(fsid);
        let mut scrubs = self.scrubs();
        scrubs.reap();
        Ok(ScrubState {
            running: scrubs.running.contains_key(fsid),
            exited: scrubs.exited.get(fsid).cloned(),
            file: self.paths.scrub_file(fsid),
            kernel_log: self.paths.scrub_log(fsid),
            kernel,
        })
    }
}

fn who(peer: &Peer) -> String {
    format!("uid {} (pid {})", peer.uid, peer.pid)
}

/// An `Err` reply for a message that isn't a call at all.
pub fn not_a_call(e: &serde_json::Error) -> Reply {
    let mut parameters = Map::new();
    parameters.insert("parameter".to_owned(), Value::from(e.to_string()));
    Reply::error(wire::INVALID_PARAMETER, parameters)
}

/// The package version plus `SPINDLE_VERSION_SUFFIX` at build time (`-dev.205+abc1234` for builds of main), like the
/// server's.
#[must_use]
pub fn version() -> String {
    format!(
        "{}{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("SPINDLE_VERSION_SUFFIX").unwrap_or_default()
    )
}

/// The host's name, as the kernel has it.
fn hostname() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

#[cfg(test)]
mod tests {
    use super::without_noise;

    #[test]
    fn drops_throughput_limit_warnings() {
        let stderr = "WARNING: failed to set scrub throughput limit on devid 1: Permission denied
ERROR: scrubbing /data failed for device id 1: ret=-1, errno=5 (Input/output error)
WARNING: failed to reset scrub throughput limit on devid 1: Permission denied
";
        assert_eq!(
            without_noise(stderr),
            "ERROR: scrubbing /data failed for device id 1: ret=-1, errno=5 (Input/output error)"
        );
        assert_eq!(without_noise(""), "");
    }
}

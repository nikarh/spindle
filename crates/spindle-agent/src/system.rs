//! What the agent finds on the host: disks (`/sys/block`), btrfs filesystems (`/sys/fs/btrfs`, mountinfo and
//! `btrfs filesystem show`), and btrfs-progs' scrub status files.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use spindle_varlink::agent::{DeviceScrub, Disk, Filesystem, Member, Power, ScrubFile, ScrubLog};

/// Where the system's files and programs are, so development can point elsewhere.
#[derive(Debug, Clone)]
pub struct Paths {
    pub sysfs: PathBuf,
    pub mountinfo: PathBuf,
    pub dev: PathBuf,
    pub status_dir: PathBuf,
    pub smartctl: PathBuf,
    pub btrfs: PathBuf,
    pub kmsg: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            sysfs: PathBuf::from("/sys"),
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            dev: PathBuf::from("/dev"),
            status_dir: PathBuf::from("/var/lib/btrfs"),
            smartctl: PathBuf::from("smartctl"),
            btrfs: PathBuf::from("btrfs"),
            kmsg: PathBuf::from("/dev/kmsg"),
        }
    }
}

/// Block devices that are never disks of their own.
const VIRTUAL: &[&str] = &[
    "loop", "ram", "zram", "dm-", "md", "sr", "nbd", "fd", "mmcblk", "vd", "xvd", "zd", "pmem",
];

/// btrfs' device error counters (`devinfo/<devid>/error_stats`).
const ERROR_STATS: &[&str] = &[
    "write_errs",
    "read_errs",
    "flush_errs",
    "corruption_errs",
    "generation_errs",
];

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

fn read_int(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse().ok()
}

/// A name as it may appear in a directory listing of sysfs: no paths, nothing hidden.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Paths {
    /// Disks the kernel lists, virtual devices left out.
    pub fn disks(&self) -> Vec<Disk> {
        let block = self.sysfs.join("block");
        let mut disks: Vec<Disk> = self
            .disk_names()
            .map(|name| {
                let dir = block.join(&name);
                let logical_block_size =
                    read_int(&dir.join("queue/logical_block_size")).unwrap_or(512);
                // `size` counts 512-byte sectors, whatever the disk's own are.
                let bytes = read_int(&dir.join("size")).unwrap_or_default() * 512;
                Disk {
                    rotational: read_int(&dir.join("queue/rotational")) == Some(1),
                    sectors: bytes / logical_block_size.max(1),
                    logical_block_size,
                    wwn: read_trimmed(&dir.join("device/wwid")).and_then(|w| wwn(&w)),
                    name,
                }
            })
            .collect();
        disks.sort_by(|a, b| a.name.cmp(&b.name));
        disks
    }

    /// A disk by its kernel name, if the kernel lists it.
    pub fn disk(&self, name: &str) -> Option<Disk> {
        if !plain(name) {
            return None;
        }
        self.disks().into_iter().find(|d| d.name == name)
    }

    pub fn device(&self, disk: &Disk) -> PathBuf {
        self.dev.join(&disk.name)
    }

    /// The kernel names of the disks in `/sys/block`, virtual devices left out.
    fn disk_names(&self) -> impl Iterator<Item = String> {
        std::fs::read_dir(self.sysfs.join("block"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| plain(name) && !VIRTUAL.iter().any(|v| name.starts_with(v)))
    }

    /// Whether each rotational disk spins, by kernel name; those that can't tell are left out. Asked often, so it
    /// reads only whether a disk rotates, not the rest of [`Self::disks`].
    pub fn power_states(&self) -> BTreeMap<String, Power> {
        let block = self.sysfs.join("block");
        self.disk_names()
            .filter(|name| read_int(&block.join(name).join("queue/rotational")) == Some(1))
            .filter_map(|name| crate::power::power(&self.dev.join(&name)).map(|p| (name, p)))
            .collect()
    }

    /// The fsids of every btrfs filesystem the kernel knows.
    pub fn fsids(&self) -> Vec<String> {
        let mut fsids: Vec<String> = std::fs::read_dir(self.sysfs.join("fs/btrfs"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|fsid| {
                plain(fsid)
                    && self
                        .sysfs
                        .join("fs/btrfs")
                        .join(fsid)
                        .join("devinfo")
                        .is_dir()
            })
            .collect();
        fsids.sort();
        fsids
    }

    /// Whether the kernel knows a btrfs filesystem by this fsid.
    pub fn knows(&self, fsid: &str) -> bool {
        self.fsids().iter().any(|f| f == fsid)
    }

    /// Every btrfs filesystem, with its devices.
    pub fn filesystems(&self) -> Vec<Filesystem> {
        let mounts = mounts(&std::fs::read_to_string(&self.mountinfo).unwrap_or_default());
        let mut found: Vec<Filesystem> = self
            .fsids()
            .into_iter()
            .map(|fsid| self.filesystem(fsid, &mounts))
            .collect();
        found.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.fsid.cmp(&b.fsid)));
        found
    }

    /// Block devices of a filesystem, with the disk each is on: `devices/<name>` links to the device in sysfs, and a
    /// partition's parent is its disk.
    fn devices(dir: &Path) -> Vec<(String, String)> {
        let mut names: Vec<(String, String)> = std::fs::read_dir(dir.join("devices"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let target = std::fs::read_link(entry.path()).unwrap_or_default();
                let parent = target
                    .parent()
                    .and_then(Path::file_name)
                    .map(|p| p.to_string_lossy().into_owned());
                let disk = match parent {
                    Some(parent) if parent != "block" => parent,
                    _ => name.clone(),
                };
                (name, disk)
            })
            .collect();
        names.sort();
        names
    }

    /// Where a filesystem is mounted, for scrubbing it: a writable mount (a scrub that repairs needs one), its
    /// top-level subvolume when that is mounted, else the shortest mount point.
    fn mountpoint(dir: &Path, mounts: &[Mount]) -> Option<PathBuf> {
        let names = Self::devices(dir);
        mounts
            .iter()
            .filter(|m| names.iter().any(|(name, _)| *name == m.source))
            .min_by_key(|m| (!m.writable, !m.top, m.path.as_os_str().len()))
            .map(|m| m.path.clone())
    }

    /// Where a filesystem the kernel knows is mounted.
    pub fn mountpoint_of(&self, fsid: &str) -> Option<PathBuf> {
        let mounts = mounts(&std::fs::read_to_string(&self.mountinfo).unwrap_or_default());
        Self::mountpoint(&self.sysfs.join("fs/btrfs").join(fsid), &mounts)
    }

    fn filesystem(&self, fsid: String, mounts: &[Mount]) -> Filesystem {
        let dir = self.sysfs.join("fs/btrfs").join(&fsid);
        let mountpoint = Self::mountpoint(&dir, mounts);
        // Which devid each device is: sysfs only numbers them, `btrfs filesystem show` names them.
        let devids = mountpoint.as_deref().map_or_default(|m| self.devids(m));
        let mut numbered: Vec<i64> = std::fs::read_dir(dir.join("devinfo"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse().ok())
            .collect();
        numbered.sort_unstable();
        let mut members = Vec::new();
        for (name, disk) in Self::devices(&dir) {
            let devid = devids.get(&name).copied().or_else(|| {
                // A single-device filesystem needs no names.
                (numbered.len() == 1)
                    .then(|| numbered.first().copied())
                    .flatten()
            });
            let Some(devid) = devid else { continue };
            let errors = std::fs::read_to_string(dir.join(format!("devinfo/{devid}/error_stats")))
                .map_or_default(|s| parse_stats(&s));
            members.push(Member {
                devid,
                name,
                disk,
                errors,
            });
        }
        members.sort_by_key(|m| m.devid);
        let used = ["data", "metadata", "system"]
            .iter()
            .filter_map(|kind| read_int(&dir.join(format!("allocation/{kind}/disk_used"))))
            .sum();
        Filesystem {
            label: read_trimmed(&dir.join("label")).unwrap_or_default(),
            fsid,
            mountpoint: mountpoint.map(|m| m.to_string_lossy().into_owned()),
            members,
            used,
        }
    }

    fn devids(&self, mountpoint: &Path) -> BTreeMap<String, i64> {
        let mountpoint = mountpoint.to_string_lossy();
        match crate::command::run(
            &self.btrfs,
            &["filesystem", "show", "--raw", &mountpoint],
            Duration::from_secs(30),
        ) {
            Ok(out) if out.status.success() => parse_show(&out.stdout),
            Ok(out) => {
                crate::log::warn(&format!(
                    "btrfs filesystem show {mountpoint} failed: {}",
                    out.stderr.trim()
                ));
                BTreeMap::new()
            }
            Err(e) => {
                crate::log::warn(&e.to_string());
                BTreeMap::new()
            }
        }
    }

    /// The scrub the kernel runs on a filesystem now, whoever started it: the progress of each device it scrubs
    /// (`BTRFS_IOC_SCRUB_PROGRESS`, which answers `ENOTCONN` for a device it doesn't), since the scrub last started or
    /// resumed. `None` when it scrubs none.
    pub fn kernel_scrub(&self, fsid: &str) -> Option<ScrubFile> {
        let dir = self.mountpoint_of(fsid).and_then(|m| File::open(m).ok())?;
        let devices: BTreeMap<String, DeviceScrub> =
            std::fs::read_dir(self.sysfs.join("fs/btrfs").join(fsid).join("devinfo"))
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| e.file_name().to_string_lossy().parse::<u64>().ok())
                .filter_map(|devid| Some((devid.to_string(), scrub_progress(&dir, devid)?)))
                .collect();
        let updated = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or_default();
        (!devices.is_empty()).then_some(ScrubFile { devices, updated })
    }

    /// The latest start and end of each device's scrub of a filesystem in the kernel's log (`/dev/kmsg`, which
    /// `CAP_SYSLOG` reads): `BTRFS info (device sda): scrub: finished on devid 1 with status: 0`. The kernel names the
    /// filesystem by one of its devices.
    pub fn scrub_log(&self, fsid: &str) -> Vec<ScrubLog> {
        let names: Vec<String> = Self::devices(&self.sysfs.join("fs/btrfs").join(fsid))
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        if names.is_empty() {
            return Vec::new();
        }
        let mut latest: BTreeMap<(i64, bool), ScrubLog> = BTreeMap::new();
        for (usec, message) in kmsg_records(&self.kmsg) {
            let Some((device, devid, status)) = parse_scrub_message(&message) else {
                continue;
            };
            if !names.contains(&device) {
                continue;
            }
            let at = boot_unix() + usec / 1_000_000;
            latest.insert((devid, status.is_some()), ScrubLog { devid, at, status });
        }
        latest.into_values().collect()
    }

    /// What btrfs-progs last wrote of a filesystem's scrub, if anything.
    pub fn scrub_file(&self, fsid: &str) -> Option<ScrubFile> {
        let path = self.status_dir.join(format!("scrub.status.{fsid}"));
        let text = std::fs::read_to_string(&path).ok()?;
        let updated = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or_default();
        let devices = parse_status(&text, fsid);
        (!devices.is_empty()).then_some(ScrubFile { devices, updated })
    }
}

/// `_IOWR(0x94, 29, struct btrfs_ioctl_scrub_args)`: the arguments are 1024 bytes.
#[cfg(not(target_env = "musl"))]
const BTRFS_IOC_SCRUB_PROGRESS: libc::c_ulong = 0xC400_941D;
#[cfg(target_env = "musl")]
const BTRFS_IOC_SCRUB_PROGRESS: libc::c_int = 0xC400_941D_u32.cast_signed();

/// The kernel's progress of its scrub of a device of the filesystem `dir` is on, if it scrubs it (`CAP_SYS_ADMIN`
/// asks).
#[allow(unsafe_code)]
fn scrub_progress(dir: &File, devid: u64) -> Option<DeviceScrub> {
    // struct btrfs_ioctl_scrub_args: devid, start, end, flags, then struct btrfs_scrub_progress (15 counters) that the
    // kernel fills in, and padding.
    let mut args = [0u64; 128];
    args[0] = devid;
    // SAFETY: `args` is the 1024 bytes the ioctl reads and writes, alive and exclusively borrowed through the call;
    // `dir` is an open descriptor.
    let result =
        unsafe { libc::ioctl(dir.as_raw_fd(), BTRFS_IOC_SCRUB_PROGRESS, args.as_mut_ptr()) };
    if result != 0 {
        return None;
    }
    let p = |i: usize| {
        args.get(4 + i)
            .map_or(0, |&v| i64::try_from(v).unwrap_or(i64::MAX))
    };
    Some(DeviceScrub {
        data_bytes_scrubbed: p(2),
        tree_bytes_scrubbed: p(3),
        read_errors: p(4),
        csum_errors: p(5),
        verify_errors: p(6),
        super_errors: p(9),
        uncorrectable_errors: p(11),
        corrected_errors: p(12),
        last_physical: p(13),
        unverified_errors: p(14),
        ..DeviceScrub::default()
    })
}

/// Every record of the kernel's log: microseconds since boot, and the message. Read without waiting (`O_NONBLOCK`):
/// each read is one record, until none is left. Nothing when it can't be read.
fn kmsg_records(path: &Path) -> Vec<(i64, String)> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return Vec::new();
    };
    let mut records = Vec::new();
    let mut buf = vec![0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let text = String::from_utf8_lossy(buf.get(..n).unwrap_or_default());
                // `prio,seq,usec,flags;message`, then continuation lines.
                let Some((head, message)) = text.split_once(';') else {
                    continue;
                };
                let Some(usec) = head.split(',').nth(2).and_then(|u| u.parse().ok()) else {
                    continue;
                };
                records.push((usec, message.lines().next().unwrap_or_default().to_owned()));
            }
            // Overwritten while being read: the next read goes on with the oldest left.
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {}
            Err(_) => break,
        }
    }
    records
}

/// When the host booted, unix seconds: the kernel's log counts from then (`CLOCK_MONOTONIC`).
#[allow(unsafe_code)]
fn boot_unix() -> i64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid timespec for clock_gettime to fill in.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut ts) };
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or_default();
    now - ts.tv_sec
}

/// `BTRFS info (device sda): scrub: started on devid 1`, or `... finished on devid 1 with status: 0`, or `... not
/// finished on devid 2 with status: -125`: the device the kernel names the filesystem by, the devid, and an end's
/// status.
fn parse_scrub_message(message: &str) -> Option<(String, i64, Option<i64>)> {
    let rest = message.strip_prefix("BTRFS ")?;
    let rest = &rest[rest.find("(device ")? + "(device ".len()..];
    let close = rest.find(')')?;
    // `(device sda)`, or with the filesystem's state: `(device sda state E)`.
    let device = rest.get(..close)?.split(' ').next()?.to_owned();
    let what = rest.get(close..)?.split_once("scrub: ")?.1;
    if let Some(devid) = what.strip_prefix("started on devid ") {
        return Some((device, devid.trim().parse().ok()?, None));
    }
    let what = what.strip_prefix("not ").unwrap_or(what);
    let (devid, status) = what
        .strip_prefix("finished on devid ")?
        .split_once(" with status: ")?;
    Some((
        device,
        devid.trim().parse().ok()?,
        Some(status.trim().parse().ok()?),
    ))
}

/// `key value` lines, as in `error_stats`.
fn parse_stats(text: &str) -> BTreeMap<String, i64> {
    text.lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(char::is_whitespace)?;
            ERROR_STATS
                .contains(&name)
                .then(|| Some((name.to_owned(), value.trim().parse().ok()?)))?
        })
        .collect()
}

/// A mount of a btrfs filesystem.
#[derive(Debug, PartialEq, Eq)]
struct Mount {
    path: PathBuf,
    /// The source device's name (`sda`).
    source: String,
    /// Whether it is the top-level subvolume.
    top: bool,
    /// Whether this mount is read-write.
    writable: bool,
}

/// Mounts of btrfs filesystems.
fn mounts(mountinfo: &str) -> Vec<Mount> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (left, right) = line.split_once(" - ")?;
            let mut right = right.split(' ');
            if right.next()? != "btrfs" {
                return None;
            }
            let source = right.next()?;
            let options = right.next().unwrap_or_default();
            let left: Vec<&str> = left.split(' ').collect();
            let mountpoint = unescape(left.get(4)?);
            let top = options.split(',').any(|o| o == "subvolid=5") || left.get(3) == Some(&"/");
            let name = source.rsplit('/').next()?.to_owned();
            let writable = left.get(5).is_some_and(|o| o.split(',').any(|o| o == "rw"));
            Some(Mount {
                path: PathBuf::from(mountpoint),
                source: name,
                top,
                writable,
            })
        })
        .collect()
}

/// The WWN of a SCSI or ATA disk's `wwid` (`naa.5000c500a1b2c3d4`), the way smartctl's identity has it
/// (`wwn-0x5000c500a1b2c3d4`). The kernel keeps it from when the disk was attached: reading it doesn't touch the
/// disk. Other kinds of `wwid` (`t10.`, `eui.`) aren't a WWN.
fn wwn(wwid: &str) -> Option<String> {
    let hex = wwid.strip_prefix("naa.")?;
    (!hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("wwn-0x{}", hex.to_ascii_lowercase()))
}

/// Mount points in mountinfo escape spaces and such as `\040`.
fn unescape(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'\\'
            && let Some(code) = bytes.get(i + 1..i + 4)
            && let Ok(code) = u8::from_str_radix(&String::from_utf8_lossy(code), 8)
        {
            out.push(code);
            i += 4;
            continue;
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `devid    1 size 16000900661248 used 14757549572096 path /dev/sdc` lines of `btrfs filesystem show --raw`.
fn parse_show(text: &str) -> BTreeMap<String, i64> {
    text.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            let after = |key: &str| {
                words
                    .iter()
                    .position(|w| *w == key)
                    .and_then(|i| words.get(i + 1))
            };
            let devid = after("devid")?.parse().ok()?;
            Some((after("path")?.rsplit('/').next()?.to_owned(), devid))
        })
        .collect()
}

/// btrfs-progs' status file: a `scrub status:1` line, then a line per device of
/// `<fsid>:<devid>|key:value|key:value...`.
fn parse_status(text: &str, fsid: &str) -> BTreeMap<String, DeviceScrub> {
    let mut devices = BTreeMap::new();
    for line in text.lines() {
        let mut fields = line.split('|');
        let Some((line_fsid, devid)) = fields.next().and_then(|h| h.rsplit_once(':')) else {
            continue;
        };
        if line_fsid != fsid || devid.parse::<i64>().is_err() {
            continue;
        }
        let mut device = DeviceScrub::default();
        for field in fields {
            let Some((key, value)) = field.split_once(':') else {
                continue;
            };
            let Ok(value) = value.trim().parse::<i64>() else {
                continue;
            };
            match key {
                "data_bytes_scrubbed" => device.data_bytes_scrubbed = value,
                "tree_bytes_scrubbed" => device.tree_bytes_scrubbed = value,
                "read_errors" => device.read_errors = value,
                "csum_errors" => device.csum_errors = value,
                "verify_errors" => device.verify_errors = value,
                "super_errors" => device.super_errors = value,
                "uncorrectable_errors" => device.uncorrectable_errors = value,
                "unverified_errors" => device.unverified_errors = value,
                "corrected_errors" => device.corrected_errors = value,
                "last_physical" => device.last_physical = value,
                "t_start" => device.started = value,
                "duration" => device.duration = value,
                "canceled" => device.canceled = value != 0,
                "finished" => device.finished = value != 0,
                _ => {}
            }
        }
        devices.insert(devid.to_owned(), device);
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_messages() {
        assert_eq!(
            parse_scrub_message("BTRFS info (device sda): scrub: started on devid 2"),
            Some(("sda".to_owned(), 2, None))
        );
        assert_eq!(
            parse_scrub_message(
                "BTRFS info (device sdb2): scrub: finished on devid 1 with status: 0"
            ),
            Some(("sdb2".to_owned(), 1, Some(0)))
        );
        assert_eq!(
            parse_scrub_message(
                "BTRFS info (device sdc state E): scrub: not finished on devid 2 with status: -125"
            ),
            Some(("sdc".to_owned(), 2, Some(-125)))
        );
        assert_eq!(
            parse_scrub_message("BTRFS info (device sda): balance: started"),
            None
        );
        assert_eq!(parse_scrub_message("usb 1-1: new device"), None);
    }

    const STATUS: &str = "scrub status:1
00000000-0000-4000-8000-000000000001:1|data_extents_scrubbed:201999780|tree_extents_scrubbed:1089572|data_bytes_scrubbed:12612530601984|tree_bytes_scrubbed:17851547648|read_errors:0|csum_errors:2|verify_errors:0|no_csum:4055842|csum_discards:0|super_errors:0|malloc_errors:0|uncorrectable_errors:0|corrected_errors:2|last_physical:12708267032576|t_start:1775679983|t_resumed:0|duration:76185|canceled:0|finished:1
00000000-0000-4000-8000-000000000001:2|data_extents_scrubbed:201999780|tree_extents_scrubbed:1089572|data_bytes_scrubbed:12612530601984|tree_bytes_scrubbed:17851547648|read_errors:0|csum_errors:0|verify_errors:0|no_csum:4055842|csum_discards:0|super_errors:0|malloc_errors:0|uncorrectable_errors:0|corrected_errors:0|last_physical:12710393544704|t_start:1775679983|t_resumed:0|duration:76198|canceled:0|finished:1
";

    #[test]
    fn status_file() {
        let file = ScrubFile {
            devices: parse_status(STATUS, "00000000-0000-4000-8000-000000000001"),
            updated: 0,
        };
        assert_eq!(file.devices.len(), 2);
        assert!(file.finished());
        assert!(!file.canceled());
        assert_eq!(file.started(), 1_775_679_983);
        assert_eq!(file.duration(), 76198);
        assert_eq!(file.sum(|d| d.csum_errors), 2);
        assert_eq!(file.device(1).map(|d| d.corrected_errors), Some(2));
        assert_eq!(file.bytes_done(), 2 * (12_612_530_601_984 + 17_851_547_648));
        assert!(parse_status(STATUS, "other").is_empty());
    }

    #[test]
    fn mountinfo() {
        let text = "28 1 0:26 /@root / rw,noatime shared:1 - btrfs /dev/sdb2 rw,ssd,subvolid=256,subvol=/@root
62 28 0:44 / /srv/pool\\040one rw,noatime shared:125 - btrfs /dev/sda rw,subvolid=5,subvol=/
63 28 0:44 /media /srv/media rw,noatime shared:125 - btrfs /dev/sda rw,subvolid=300,subvol=/media
70 28 0:50 / /boot rw - vfat /dev/sdb1 rw";
        let m = mounts(text);
        assert_eq!(m.len(), 3);
        assert_eq!(
            m[1],
            Mount {
                path: PathBuf::from("/srv/pool one"),
                source: "sda".to_owned(),
                top: true,
                writable: true,
            }
        );
        assert!(!m[2].top);
    }

    #[test]
    fn wwn_from_wwid() {
        assert_eq!(
            wwn("naa.5000C5000BADC0DE").as_deref(),
            Some("wwn-0x5000c5000badc0de")
        );
        assert_eq!(wwn("t10.ATA     SomeDisk"), None);
        assert_eq!(wwn("eui.0025388b91b2c3d4"), None);
        assert_eq!(wwn("naa."), None);
    }

    #[test]
    fn prefers_a_writable_mount() {
        // The top-level subvolume mounted read-only, subvolumes read-write: a scrub needs a writable mount.
        let text = "62 28 0:44 / /mnt ro,noatime shared:125 - btrfs /dev/sdc ro,subvolid=5,subvol=/
63 28 0:44 /data /srv/data rw,noatime shared:126 - btrfs /dev/sdc rw,subvolid=256,subvol=/data
64 28 0:44 /data/x /srv/data/x/y rw,noatime shared:127 - btrfs /dev/sdc rw,subvolid=257,subvol=/data/x";
        let m = mounts(text);
        assert!(!m[0].writable && m[1].writable);
        // A filesystem's sysfs directory, with its one device.
        let dir = std::env::temp_dir().join(format!("spindle-agent-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("devices/sdc")).unwrap();
        let found = Paths::mountpoint(&dir, &m);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(PathBuf::from("/srv/data")));
    }

    #[test]
    fn show() {
        let text = "Label: 'big'  uuid: 00000000-0000-4000-8000-000000000001
\tTotal devices 2 FS bytes used 14543784722432
\tdevid    1 size 16000900661248 used 14757549572096 path /dev/sdc
\tdevid    2 size 16000900661248 used 14759730610176 path /dev/sdd
";
        let ids = parse_show(text);
        assert_eq!(ids.get("sdc"), Some(&1));
        assert_eq!(ids.get("sdd"), Some(&2));
    }

    #[test]
    fn stats() {
        let s = parse_stats(
            "write_errs 0\nread_errs 1\nflush_errs 0\ncorruption_errs 3\ngeneration_errs 0\nbogus 9\n",
        );
        assert_eq!(s.get("corruption_errs"), Some(&3));
        assert_eq!(s.len(), 5);
    }

    #[test]
    fn names() {
        assert!(plain("sda"));
        assert!(plain("nvme0n1"));
        assert!(plain("00000000-0000-4000-8000-000000000001"));
        assert!(!plain("../sda"));
        assert!(!plain("."));
        assert!(!plain("sd a"));
        assert!(!plain(""));
    }
}

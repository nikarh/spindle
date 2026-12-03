//! btrfs: the filesystems and their devices (sysfs), their error counters, and scrubs (btrfs-progs).
//!
//! A scrub runs as `btrfs scrub start -B` (or `resume -B`), a child of the agent: btrfs-progs writes its progress to
//! `/var/lib/btrfs/scrub.status.<fsid>` while it runs, which is where spindle reads it from. When the agent stops, the
//! child cancels the scrub; the next agent resumes it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::{Child, Command};

/// A device's error counters (`devinfo/<devid>/error_stats`).
pub const DEVICE_STATS: &[(&str, &str)] = &[
    ("write_errs", "btrfs.write_errs"),
    ("read_errs", "btrfs.read_errs"),
    ("flush_errs", "btrfs.flush_errs"),
    ("corruption_errs", "btrfs.corruption_errs"),
    ("generation_errs", "btrfs.generation_errs"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub devid: i64,
    /// The block device btrfs uses: a disk (`sda`) or a partition of one (`sdb2`).
    pub name: String,
    /// The disk it is on (`sdb` for `sdb2`).
    pub disk: String,
    /// Error counters, by spindle's key (`btrfs.corruption_errs`).
    pub stats: Vec<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filesystem {
    pub fsid: String,
    pub label: String,
    /// Where it is mounted (its top-level subvolume when that is mounted). Scrubs need a mount.
    pub mountpoint: Option<PathBuf>,
    pub members: Vec<Member>,
    /// Bytes a scrub reads: what is used, every copy counted.
    pub used: i64,
}

/// Where the system's files are, so tests and development can point elsewhere.
#[derive(Debug, Clone)]
pub struct Paths {
    pub sysfs: PathBuf,
    pub mountinfo: PathBuf,
    pub status_dir: PathBuf,
    pub program: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        Self {
            sysfs: PathBuf::from("/sys"),
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            status_dir: PathBuf::from("/var/lib/btrfs"),
            program: PathBuf::from("btrfs"),
        }
    }
}

fn read_trimmed(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_owned())
}

fn read_int(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse().ok()
}

/// `key value` lines, as in `error_stats`.
fn parse_stats(text: &str) -> Vec<(String, i64)> {
    let by_name: BTreeMap<&str, i64> = text
        .lines()
        .filter_map(|line| {
            let (name, value) = line.split_once(char::is_whitespace)?;
            Some((name, value.trim().parse().ok()?))
        })
        .collect();
    DEVICE_STATS
        .iter()
        .filter_map(|(name, key)| by_name.get(name).map(|v| ((*key).to_owned(), *v)))
        .collect()
}

/// Mounts of btrfs filesystems: (mount point, source device's name, whether it is the top-level subvolume).
fn mounts(mountinfo: &str) -> Vec<(PathBuf, String, bool)> {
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
            Some((PathBuf::from(mountpoint), name, top))
        })
        .collect()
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
            let devid = words
                .iter()
                .position(|w| *w == "devid")
                .and_then(|i| words.get(i + 1))?
                .parse()
                .ok()?;
            let path = words
                .iter()
                .position(|w| *w == "path")
                .and_then(|i| words.get(i + 1))?;
            Some((path.rsplit('/').next()?.to_owned(), devid))
        })
        .collect()
}

impl Paths {
    /// Every btrfs filesystem the kernel knows, with its devices.
    pub async fn discover(&self) -> Vec<Filesystem> {
        let root = self.sysfs.join("fs/btrfs");
        let Ok(entries) = std::fs::read_dir(&root) else {
            return Vec::new();
        };
        let mountinfo = std::fs::read_to_string(&self.mountinfo).unwrap_or_default();
        let mounts = mounts(&mountinfo);
        let mut found = Vec::new();
        for entry in entries.flatten() {
            let dir = entry.path();
            let fsid = entry.file_name().to_string_lossy().into_owned();
            if !dir.join("devinfo").is_dir() {
                continue;
            }
            found.push(self.filesystem(&dir, fsid, &mounts).await);
        }
        found.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.fsid.cmp(&b.fsid)));
        found
    }

    async fn filesystem(
        &self,
        dir: &Path,
        fsid: String,
        mounts: &[(PathBuf, String, bool)],
    ) -> Filesystem {
        // Block devices: `devices/<name>` links to the device in sysfs; a partition's parent is its disk.
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir.join("devices"))
            .into_iter()
            .flatten()
            .flatten()
        {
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
            names.push((name, disk));
        }
        names.sort();

        let mountpoint = mounts
            .iter()
            .filter(|(_, source, _)| names.iter().any(|(name, _)| name == source))
            .min_by_key(|(path, _, top)| (!top, path.as_os_str().len()))
            .map(|(path, _, _)| path.clone());

        // Which devid each device is: sysfs only numbers them, `btrfs filesystem show` names them.
        let devids = match &mountpoint {
            Some(mountpoint) => self.devids(mountpoint).await,
            None => BTreeMap::new(),
        };
        let mut members = Vec::new();
        let mut unnamed: Vec<i64> = std::fs::read_dir(dir.join("devinfo"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_string_lossy().parse().ok())
            .collect();
        unnamed.sort_unstable();
        for (name, disk) in names {
            let devid = devids.get(&name).copied().or_else(|| {
                // A single-device filesystem needs no names.
                (unnamed.len() == 1)
                    .then(|| unnamed.first().copied())
                    .flatten()
            });
            let Some(devid) = devid else { continue };
            let stats = std::fs::read_to_string(dir.join(format!("devinfo/{devid}/error_stats")))
                .map_or_default(|s| parse_stats(&s));
            members.push(Member {
                devid,
                name,
                disk,
                stats,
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
            mountpoint,
            members,
            used,
        }
    }

    async fn devids(&self, mountpoint: &Path) -> BTreeMap<String, i64> {
        let output = Command::new(&self.program)
            .args(["filesystem", "show", "--raw"])
            .arg(mountpoint)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output()
            .await;
        match output {
            Ok(output) if output.status.success() => {
                parse_show(&String::from_utf8_lossy(&output.stdout))
            }
            Ok(output) => {
                tracing::warn!(
                    mountpoint = %mountpoint.display(),
                    error = %String::from_utf8_lossy(&output.stderr).trim(),
                    "btrfs filesystem show failed"
                );
                BTreeMap::new()
            }
            Err(e) => {
                tracing::warn!(program = %self.program.display(), error = %e, "Couldn't run btrfs");
                BTreeMap::new()
            }
        }
    }

    /// What btrfs-progs last wrote of a filesystem's scrub, if anything.
    pub fn scrub_status(&self, fsid: &str) -> Option<ScrubStatus> {
        let text =
            std::fs::read_to_string(self.status_dir.join(format!("scrub.status.{fsid}"))).ok()?;
        parse_status(&text, fsid)
    }

    /// Starts a scrub (or resumes the one that was stopped), as a child that ends with it.
    pub fn scrub(&self, mountpoint: &Path, resume: bool) -> Result<Child, String> {
        Command::new(&self.program)
            .args(["scrub", if resume { "resume" } else { "start" }, "-B", "-d"])
            .arg(mountpoint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(false)
            .spawn()
            .map_err(|e| format!("running {}: {e}", self.program.display()))
    }

    pub async fn cancel(&self, mountpoint: &Path) -> Result<(), String> {
        let output = Command::new(&self.program)
            .args(["scrub", "cancel"])
            .arg(mountpoint)
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| format!("running {}: {e}", self.program.display()))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
        }
    }
}

/// A device's part of a scrub.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeviceScrub {
    pub data_bytes_scrubbed: i64,
    pub tree_bytes_scrubbed: i64,
    pub read_errors: i64,
    pub csum_errors: i64,
    pub verify_errors: i64,
    pub super_errors: i64,
    pub uncorrectable_errors: i64,
    pub unverified_errors: i64,
    pub corrected_errors: i64,
    pub last_physical: i64,
    pub started: i64,
    pub duration: i64,
    pub canceled: bool,
    pub finished: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScrubStatus {
    pub devices: BTreeMap<i64, DeviceScrub>,
}

impl ScrubStatus {
    pub fn started(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.started)
            .min()
            .unwrap_or_default()
    }

    pub fn finished(&self) -> bool {
        !self.devices.is_empty() && self.devices.values().all(|d| d.finished)
    }

    pub fn canceled(&self) -> bool {
        self.devices.values().any(|d| d.canceled)
    }

    pub fn duration(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.duration)
            .max()
            .unwrap_or_default()
    }

    pub fn bytes_done(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.data_bytes_scrubbed + d.tree_bytes_scrubbed)
            .sum()
    }

    pub fn sum(&self, f: impl Fn(&DeviceScrub) -> i64) -> i64 {
        self.devices.values().map(f).sum()
    }
}

/// btrfs-progs' status file: a `scrub status:1` line, then a line per device of
/// `<fsid>:<devid>|key:value|key:value...`.
pub fn parse_status(text: &str, fsid: &str) -> Option<ScrubStatus> {
    let mut status = ScrubStatus::default();
    for line in text.lines() {
        let mut fields = line.split('|');
        let Some((line_fsid, devid)) = fields.next().and_then(|h| h.rsplit_once(':')) else {
            continue;
        };
        if line_fsid != fsid {
            continue;
        }
        let Ok(devid) = devid.parse() else { continue };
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
        status.devices.insert(devid, device);
    }
    (!status.devices.is_empty()).then_some(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "scrub status:1
00000000-0000-4000-8000-000000000001:1|data_extents_scrubbed:201999780|tree_extents_scrubbed:1089572|data_bytes_scrubbed:12612530601984|tree_bytes_scrubbed:17851547648|read_errors:0|csum_errors:2|verify_errors:0|no_csum:4055842|csum_discards:0|super_errors:0|malloc_errors:0|uncorrectable_errors:0|corrected_errors:2|last_physical:12708267032576|t_start:1775679983|t_resumed:0|duration:76185|canceled:0|finished:1
00000000-0000-4000-8000-000000000001:2|data_extents_scrubbed:201999780|tree_extents_scrubbed:1089572|data_bytes_scrubbed:12612530601984|tree_bytes_scrubbed:17851547648|read_errors:0|csum_errors:0|verify_errors:0|no_csum:4055842|csum_discards:0|super_errors:0|malloc_errors:0|uncorrectable_errors:0|corrected_errors:0|last_physical:12710393544704|t_start:1775679983|t_resumed:0|duration:76198|canceled:0|finished:1
";

    #[test]
    fn status_file() {
        let status = parse_status(STATUS, "00000000-0000-4000-8000-000000000001").unwrap();
        assert_eq!(status.devices.len(), 2);
        assert!(status.finished());
        assert!(!status.canceled());
        assert_eq!(status.started(), 1_775_679_983);
        assert_eq!(status.duration(), 76198);
        assert_eq!(status.sum(|d| d.csum_errors), 2);
        assert_eq!(
            status.bytes_done(),
            2 * (12_612_530_601_984 + 17_851_547_648)
        );
        assert!(parse_status(STATUS, "other").is_none());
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
            (PathBuf::from("/srv/pool one"), "sda".to_owned(), true)
        );
        assert!(!m[2].2);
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
            "write_errs 0\nread_errs 1\nflush_errs 0\ncorruption_errs 3\ngeneration_errs 0\n",
        );
        assert!(s.contains(&("btrfs.corruption_errs".to_owned(), 3)));
        assert_eq!(s.len(), 5);
    }
}

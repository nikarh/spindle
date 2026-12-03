//! The configuration file (`/etc/spindle/config.toml`). Every setting has a default: an empty file is a valid
//! configuration.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The database. Default: `spindle.db` in `$STATE_DIRECTORY` (systemd's `StateDirectory`), else
    /// `/var/lib/spindle`.
    pub database: Option<PathBuf>,
    pub ui: Ui,
    pub smart: Smart,
    pub self_tests: SelfTests,
    pub scrub: Scrub,
    pub health: Health,
    pub paths: Paths,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Ui {
    /// A unix socket for the UI, for `spindle ui-proxy` in a container. `""`: none.
    pub socket: Option<PathBuf>,
    /// An address to serve the UI on over TCP, without any authentication: for development, or behind a proxy that
    /// authenticates on this host.
    pub listen: Option<String>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            socket: Some(PathBuf::from("/run/spindle-ui/ui.sock")),
            listen: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Smart {
    /// How often disks are read. A disk that sleeps is not woken: it is read the next time it is awake.
    #[serde(with = "duration")]
    pub interval: Duration,
    /// The disks to read, as device paths. Empty: every disk the kernel lists in /sys/block, except virtual ones.
    pub devices: Vec<PathBuf>,
    /// Kernel names (`sdf`, `nvme1n1`) never read.
    pub exclude: Vec<String>,
}

impl Default for Smart {
    fn default() -> Self {
        Self {
            interval: Duration::from_mins(30),
            devices: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct SelfTests {
    /// How often each disk runs a short self-test (a minute or two). `off`: never.
    #[serde(with = "optional_duration")]
    pub short: Option<Duration>,
    /// How often each disk runs a long (extended) self-test, which reads the whole surface: hours to more than a day
    /// on large disks. One disk at a time, never during a scrub of its filesystem. `off`: never.
    #[serde(with = "optional_duration")]
    pub long: Option<Duration>,
    /// Local hours in which scheduled tests start, `start-end` (`1-6`: from 01:00 until 06:00; `22-4` wraps).
    pub hours: Hours,
}

impl Default for SelfTests {
    fn default() -> Self {
        Self {
            short: Some(Duration::from_hours(7 * 24)),
            long: Some(Duration::from_hours(30 * 24)),
            hours: Hours { start: 1, end: 6 },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Scrub {
    /// How often each btrfs filesystem is scrubbed. `off`: never (scrubs can still be started from the UI).
    #[serde(with = "optional_duration")]
    pub every: Option<Duration>,
    /// Local hours in which scheduled scrubs start.
    pub hours: Hours,
    /// Resume a scrub that stopped with the agent, when the agent starts again.
    pub resume: bool,
}

impl Default for Scrub {
    fn default() -> Self {
        Self {
            every: Some(Duration::from_hours(30 * 24)),
            hours: Hours { start: 1, end: 6 },
            resume: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Health {
    /// For how long a rise of an error counter is a warning. After that, with no new rise, the disk is stable again
    /// and the counter shows as a notice.
    #[serde(with = "duration")]
    pub recent: Duration,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            recent: Duration::from_hours(30 * 24),
        }
    }
}

/// Programs and system files: the defaults are right on a real system; development points them at fixtures.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Paths {
    pub smartctl: PathBuf,
    pub btrfs: PathBuf,
    pub sysfs: PathBuf,
    pub mountinfo: PathBuf,
    pub btrfs_status: PathBuf,
}

impl Default for Paths {
    fn default() -> Self {
        let btrfs = crate::btrfs::Paths::default();
        Self {
            smartctl: PathBuf::from("smartctl"),
            btrfs: btrfs.program,
            sysfs: btrfs.sysfs,
            mountinfo: btrfs.mountinfo,
            btrfs_status: btrfs.status_dir,
        }
    }
}

/// A span of local hours: `start` inclusive, `end` exclusive, wrapping past midnight when `end <= start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hours {
    pub start: u8,
    pub end: u8,
}

impl Hours {
    pub fn contains(self, hour: u8) -> bool {
        if self.start < self.end {
            (self.start..self.end).contains(&hour)
        } else {
            hour >= self.start || hour < self.end
        }
    }

    pub fn any(self) -> bool {
        self.start == self.end || (self.start == 0 && self.end == 24)
    }
}

impl std::fmt::Display for Hours {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.start, self.end)
    }
}

impl<'de> Deserialize<'de> for Hours {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        parse_hours(&s).map_err(serde::de::Error::custom)
    }
}

pub fn parse_hours(s: &str) -> Result<Hours, String> {
    let bad = || format!("{s:?}: expected hours as start-end, such as 1-6");
    let (start, end) = s.split_once('-').ok_or_else(bad)?;
    let start: u8 = start.trim().parse().map_err(|_| bad())?;
    let end: u8 = end.trim().parse().map_err(|_| bad())?;
    if start > 23 || end > 24 {
        return Err(bad());
    }
    Ok(Hours { start, end })
}

/// `30s`, `30m`, `12h`, `7d`, `2w`.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let number: u64 = number
        .parse()
        .map_err(|_| format!("{s:?}: expected a number and a unit (s, m, h, d, w), such as 30m"))?;
    let seconds = match unit.trim() {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 7 * 86400,
        _ => return Err(format!("{s:?}: the unit must be one of s, m, h, d, w")),
    };
    if number == 0 {
        return Err(format!(
            "{s:?}: must be more than zero (to turn it off, use \"off\" where allowed)"
        ));
    }
    Ok(Duration::from_secs(number * seconds))
}

mod duration {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
        super::parse_duration(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

mod optional_duration {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
        let s = String::deserialize(d)?;
        if s.trim() == "off" {
            return Ok(None);
        }
        super::parse_duration(&s)
            .map(Some)
            .map_err(serde::de::Error::custom)
    }
}

impl Config {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn database(&self) -> PathBuf {
        if let Some(path) = &self.database {
            return path.clone();
        }
        std::env::var_os("STATE_DIRECTORY")
            .and_then(|dirs| std::env::split_paths(&dirs).next())
            .unwrap_or_else(|| PathBuf::from("/var/lib/spindle"))
            .join("spindle.db")
    }

    pub fn btrfs(&self) -> crate::btrfs::Paths {
        crate::btrfs::Paths {
            sysfs: self.paths.sysfs.clone(),
            mountinfo: self.paths.mountinfo.clone(),
            status_dir: self.paths.btrfs_status.clone(),
            program: self.paths.btrfs.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_valid() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config.smart.interval, Duration::from_mins(30));
        assert_eq!(config.self_tests.hours, Hours { start: 1, end: 6 });
    }

    #[test]
    fn settings() {
        let config: Config = toml::from_str(
            r#"
            [self_tests]
            short = "1w"
            long = "off"
            hours = "22-4"
            [scrub]
            every = "14d"
            "#,
        )
        .unwrap();
        assert_eq!(config.self_tests.long, None);
        assert_eq!(config.self_tests.short, Some(Duration::from_hours(7 * 24)));
        assert!(config.self_tests.hours.contains(23));
        assert!(config.self_tests.hours.contains(3));
        assert!(!config.self_tests.hours.contains(4));
        assert!(toml::from_str::<Config>("[smart]\ninterval = \"0m\"").is_err());
        assert!(toml::from_str::<Config>("[smart]\nbogus = 1").is_err());
    }
}

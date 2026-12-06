//! The configuration file (`/etc/spindle/config.toml`). Every setting has a default: an empty file is a valid
//! configuration.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

const DAY: u64 = 24;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Config {
    /// The database.
    pub database: PathBuf,
    /// The agent's socket.
    pub agent: PathBuf,
    pub http: Http,
    pub smart: Smart,
    pub schedule: Schedule,
    pub tests: Tests,
    pub scrub: Scrub,
    pub health: Health,
    pub notify: Notify,
    /// Settings of single disks, by WWN ident (`wwn-0x…`), serial number or kernel name (`sda`), tried in that order.
    pub disks: BTreeMap<String, DiskSettings>,
    /// Settings of single btrfs filesystems, by label or fsid.
    pub filesystems: BTreeMap<String, FilesystemSettings>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database: PathBuf::from("/data/spindle.db"),
            agent: PathBuf::from("/run/spindle/agent.sock"),
            http: Http::default(),
            smart: Smart::default(),
            schedule: Schedule::default(),
            tests: Tests::default(),
            scrub: Scrub::default(),
            health: Health::default(),
            notify: Notify::default(),
            disks: BTreeMap::new(),
            filesystems: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Http {
    pub listen: String,
    /// Addresses (CIDR) of the reverse proxy that authenticates users: only requests from them are answered.
    /// `$SPINDLE_TRUSTED_PROXIES` (comma-separated) replaces it.
    pub trusted_proxies: Vec<String>,
    /// A header the reverse proxy sets to the user it authenticated (`Remote-User`): only requests naming a user are
    /// answered. `$SPINDLE_USER_HEADER` replaces it.
    pub user_header: Option<String>,
}

impl Default for Http {
    fn default() -> Self {
        Self {
            listen: "0.0.0.0:8080".to_owned(),
            trusted_proxies: Vec::new(),
            user_header: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Smart {
    /// How often an awake disk is read. A disk that sleeps is not woken for it: it is read once it is awake.
    #[serde(with = "duration")]
    pub interval: Duration,
    /// How often a disk not read for `interval` is checked for being awake with smartctl (without waking it), so one
    /// that wakes between readings is read while it is up. A disk the agent tells the power state of is checked every
    /// `power` instead, and not probed while it sleeps.
    #[serde(with = "duration")]
    pub probe: Duration,
    /// How often the agent is asked whether the hard disks spin (ATA CHECK POWER MODE: it doesn't wake them, and costs
    /// an ioctl per disk): how soon a disk shows asleep or awake, and a disk that woke is read.
    #[serde(with = "duration")]
    pub power: Duration,
    /// A disk that has slept through every reading this long is woken to be read. `off`: never.
    #[serde(with = "optional_duration")]
    pub wake: Option<Duration>,
    /// The local hours it is woken in. Unset: the schedule's hours.
    pub wake_hours: Option<Hours>,
    /// Kernel names (`sdf`, `nvme1n1`) never read.
    pub exclude: Vec<String>,
}

impl Default for Smart {
    fn default() -> Self {
        Self {
            interval: Duration::from_mins(30),
            probe: Duration::from_mins(5),
            power: Duration::from_secs(10),
            wake: Some(Duration::from_hours(24)),
            wake_hours: None,
            exclude: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Schedule {
    /// Local hours in which scheduled work runs: self-tests start, extended self-tests and scrubs run (a scrub still
    /// running when they end is paused until the next day, a segment of an extended self-test is stopped and the next
    /// one goes on from where it got).
    pub hours: Hours,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            hours: Hours { start: 8, end: 13 },
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tests {
    /// How often each disk runs a short self-test (a minute or two). `off`: never.
    #[serde(with = "optional_duration")]
    pub short: Option<Duration>,
    /// How often each disk's whole surface is read by extended self-tests: in one test when it fits in the hours, else
    /// in segments (selective self-tests) over as many days as it takes. One disk at a time, never during a scrub.
    /// `off`: never.
    #[serde(with = "optional_duration")]
    pub long: Option<Duration>,
}

impl Default for Tests {
    fn default() -> Self {
        Self {
            short: Some(Duration::from_hours(30 * DAY)),
            long: Some(Duration::from_hours(180 * DAY)),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Scrub {
    /// How often each btrfs filesystem is scrubbed. `off`: never (scrubs can still be started from the UI).
    #[serde(with = "optional_duration")]
    pub every: Option<Duration>,
}

impl Default for Scrub {
    fn default() -> Self {
        Self {
            every: Some(Duration::from_hours(90 * DAY)),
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
            recent: Duration::from_hours(30 * DAY),
        }
    }
}

/// Notifications through an ntfy server. Without `url` none are sent.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Notify {
    /// The ntfy server (`https://ntfy.example.org`, `http://ntfy`). `$SPINDLE_NOTIFY_URL` replaces it.
    pub url: Option<String>,
    /// The topic messages go to. `$SPINDLE_NOTIFY_TOPIC` replaces it.
    pub topic: String,
    /// An access token, sent as `Authorization: Bearer`. `$SPINDLE_NOTIFY_TOKEN` replaces it.
    pub token: Option<String>,
    /// A file holding the access token (a secret's). `$SPINDLE_NOTIFY_TOKEN_FILE` replaces it.
    pub token_file: Option<PathBuf>,
    /// Spindle's address as its users open it: a message opens the page of its disk or filesystem.
    /// `$SPINDLE_NOTIFY_LINK` replaces it.
    pub link: Option<String>,
    /// Problems: a disk's status getting worse, a counter rising, a self-test or scrub that fails or finds errors,
    /// the agent out of reach.
    pub errors: bool,
    /// Self-tests (short, long, slices of a long pass): when they start, finish, both, or `off`.
    pub tests: Phases,
    /// Scrubs: when they start, finish, both, or `off`.
    pub scrubs: Phases,
    /// The ntfy priority of problems, and of a test or scrub that finished with one.
    pub error_priority: Priority,
    /// The priority of a test or scrub that started.
    pub start_priority: Priority,
    /// The priority of a test or scrub that finished without a problem.
    pub finish_priority: Priority,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            url: None,
            topic: "spindle".to_owned(),
            token: None,
            token_file: None,
            link: None,
            errors: true,
            tests: Phases::Both,
            scrubs: Phases::Both,
            error_priority: Priority(4),
            start_priority: Priority(2),
            finish_priority: Priority(3),
        }
    }
}

/// Which ends of a task are notified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phases {
    Both,
    Start,
    Finish,
    Off,
}

impl Phases {
    pub fn start(self) -> bool {
        matches!(self, Self::Both | Self::Start)
    }

    pub fn finish(self) -> bool {
        matches!(self, Self::Both | Self::Finish)
    }
}

/// An ntfy priority, 1 to 5: `min`, `low`, `default`, `high`, `max` (or `urgent`), or the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Priority(pub u8);

impl<'de> Deserialize<'de> for Priority {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl serde::de::Visitor<'_> for Visitor {
            type Value = Priority;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a priority: min, low, default, high, max, or 1 to 5")
            }

            fn visit_i64<E: serde::de::Error>(self, n: i64) -> Result<Priority, E> {
                u8::try_from(n)
                    .ok()
                    .filter(|n| (1..=5).contains(n))
                    .map(Priority)
                    .ok_or_else(|| E::custom(format!("{n}: a priority is 1 to 5")))
            }

            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Priority, E> {
                let n = match s.trim() {
                    "min" | "1" => 1,
                    "low" | "2" => 2,
                    "default" | "3" => 3,
                    "high" | "4" => 4,
                    "max" | "urgent" | "5" => 5,
                    _ => {
                        return Err(E::custom(format!(
                            "{s:?}: {}",
                            "expected min, low, default, high or max"
                        )));
                    }
                };
                Ok(Priority(n))
            }
        }
        d.deserialize_any(Visitor)
    }
}

/// A disk's own schedule: what it doesn't set comes from `[tests]` and `[schedule]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DiskSettings {
    pub short: Option<Every>,
    pub long: Option<Every>,
    pub hours: Option<Hours>,
}

/// A filesystem's own schedule: what it doesn't set comes from `[scrub]` and `[schedule]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FilesystemSettings {
    pub every: Option<Every>,
    pub hours: Option<Hours>,
}

/// What applies to one disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSchedule {
    pub short: Option<Duration>,
    pub long: Option<Duration>,
    pub hours: Hours,
}

/// What applies to one filesystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilesystemSchedule {
    pub every: Option<Duration>,
    pub hours: Hours,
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

/// A disk's or filesystem's own interval: a duration, or `off`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Every(pub Option<Duration>);

impl<'de> Deserialize<'de> for Every {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        optional_duration::deserialize(d).map(Self)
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

    /// The trusted proxies, the user header and the notifications' server, from the environment when it sets them.
    pub fn apply_env(&mut self) {
        self.apply_env_from(|name| std::env::var(name).ok());
    }

    fn apply_env_from(&mut self, var: impl Fn(&str) -> Option<String>) {
        let set = |name: &str| {
            var(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        if let Some(env) = set("SPINDLE_TRUSTED_PROXIES") {
            self.http.trusted_proxies = env
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(env) = set("SPINDLE_USER_HEADER") {
            self.http.user_header = Some(env);
        }
        let notify = &mut self.notify;
        if let Some(env) = set("SPINDLE_NOTIFY_URL") {
            notify.url = Some(env);
        }
        if let Some(env) = set("SPINDLE_NOTIFY_TOPIC") {
            notify.topic = env;
        }
        if let Some(env) = set("SPINDLE_NOTIFY_TOKEN") {
            notify.token = Some(env);
        }
        if let Some(env) = set("SPINDLE_NOTIFY_TOKEN_FILE") {
            notify.token_file = Some(PathBuf::from(env));
        }
        if let Some(env) = set("SPINDLE_NOTIFY_LINK") {
            notify.link = Some(env);
        }
    }

    /// The schedule of a disk: its own settings (found by ident, serial or kernel name), else the defaults.
    pub fn disk(&self, ident: &str, serial: &str, name: &str) -> DiskSchedule {
        let own = [ident, serial, name]
            .iter()
            .filter(|k| !k.is_empty())
            .find_map(|k| self.disks.get(*k));
        DiskSchedule {
            short: own.and_then(|o| o.short).map_or(self.tests.short, |e| e.0),
            long: own.and_then(|o| o.long).map_or(self.tests.long, |e| e.0),
            hours: own.and_then(|o| o.hours).unwrap_or(self.schedule.hours),
        }
    }

    /// The schedule of a filesystem: its own settings (by label or fsid), else the defaults.
    pub fn filesystem(&self, label: &str, fsid: &str) -> FilesystemSchedule {
        let own = [label, fsid]
            .iter()
            .filter(|k| !k.is_empty())
            .find_map(|k| self.filesystems.get(*k));
        FilesystemSchedule {
            every: own.and_then(|o| o.every).map_or(self.scrub.every, |e| e.0),
            hours: own.and_then(|o| o.hours).unwrap_or(self.schedule.hours),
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
        assert_eq!(config.smart.probe, Duration::from_mins(5));
        assert_eq!(config.smart.power, Duration::from_secs(10));
        assert_eq!(config.smart.wake, Some(Duration::from_hours(24)));
        assert_eq!(config.smart.wake_hours, None);
        assert_eq!(config.schedule.hours, Hours { start: 8, end: 13 });
        assert_eq!(config.tests.long, Some(Duration::from_hours(180 * 24)));
        assert_eq!(config.scrub.every, Some(Duration::from_hours(90 * 24)));
    }

    #[test]
    fn settings() {
        let config: Config = toml::from_str(
            r#"
            [schedule]
            hours = "22-4"
            [tests]
            short = "1w"
            long = "off"
            [scrub]
            every = "14d"
            "#,
        )
        .unwrap();
        assert_eq!(config.tests.long, None);
        assert_eq!(config.tests.short, Some(Duration::from_hours(7 * 24)));
        assert!(config.schedule.hours.contains(23));
        assert!(config.schedule.hours.contains(3));
        assert!(!config.schedule.hours.contains(4));
        assert!(toml::from_str::<Config>("[smart]\ninterval = \"0m\"").is_err());
        assert!(toml::from_str::<Config>("[smart]\nbogus = 1").is_err());
        let config: Config = toml::from_str(
            "[smart]\nprobe = \"2m\"\npower = \"30s\"\nwake = \"off\"\nwake_hours = \"3-5\"",
        )
        .unwrap();
        assert_eq!(config.smart.probe, Duration::from_mins(2));
        assert_eq!(config.smart.power, Duration::from_secs(30));
        assert_eq!(config.smart.wake, None);
        assert_eq!(config.smart.wake_hours, Some(Hours { start: 3, end: 5 }));
    }

    #[test]
    fn own_settings() {
        let config: Config = toml::from_str(
            r#"
            [disks."wwn-0x5000000000000001"]
            long = "off"
            [disks.SERIAL2]
            short = "7d"
            hours = "9-12"
            [disks.sdc]
            long = "90d"
            [filesystems.archive]
            every = "off"
            [filesystems.00000000-0000-4000-8000-000000000001]
            hours = "10-11"
            "#,
        )
        .unwrap();
        let a = config.disk("wwn-0x5000000000000001", "SERIAL1", "sda");
        assert_eq!(a.long, None);
        assert_eq!(a.short, config.tests.short);
        assert_eq!(a.hours, config.schedule.hours);
        let b = config.disk("wwn-0x5000000000000002", "SERIAL2", "sdb");
        assert_eq!(b.short, Some(Duration::from_hours(7 * 24)));
        assert_eq!(b.hours, Hours { start: 9, end: 12 });
        let c = config.disk("wwn-0x5000000000000003", "SERIAL3", "sdc");
        assert_eq!(c.long, Some(Duration::from_hours(90 * 24)));
        assert_eq!(config.filesystem("archive", "x").every, None);
        let mirror = config.filesystem("mirror", "00000000-0000-4000-8000-000000000001");
        assert_eq!(mirror.every, config.scrub.every);
        assert_eq!(mirror.hours, Hours { start: 10, end: 11 });
        assert!(toml::from_str::<Config>("[disks.sda]\nevery = \"1d\"").is_err());
    }

    #[test]
    fn notifications() {
        let config: Config = toml::from_str("").unwrap();
        let notify = &config.notify;
        assert_eq!(notify.url, None);
        assert_eq!(notify.topic, "spindle");
        assert!(notify.errors);
        assert_eq!((notify.tests, notify.scrubs), (Phases::Both, Phases::Both));
        assert_eq!(
            (
                notify.error_priority,
                notify.start_priority,
                notify.finish_priority
            ),
            (Priority(4), Priority(2), Priority(3))
        );

        let mut config: Config = toml::from_str(
            r#"
            [notify]
            url = "https://ntfy.example.org"
            topic = "disks"
            token_file = "/run/secrets/ntfy"
            link = "https://spindle.example.org/"
            errors = false
            tests = "finish"
            scrubs = "off"
            error_priority = "max"
            start_priority = 1
            finish_priority = "low"
            "#,
        )
        .unwrap();
        let notify = &config.notify;
        assert_eq!(notify.url.as_deref(), Some("https://ntfy.example.org"));
        assert_eq!(notify.topic, "disks");
        assert!(!notify.errors);
        assert!(notify.tests.finish() && !notify.tests.start());
        assert!(!notify.scrubs.finish() && !notify.scrubs.start());
        assert_eq!(
            (
                notify.error_priority,
                notify.start_priority,
                notify.finish_priority
            ),
            (Priority(5), Priority(1), Priority(2))
        );
        assert!(toml::from_str::<Config>("[notify]\ntests = \"sometimes\"").is_err());
        assert!(toml::from_str::<Config>("[notify]\nerror_priority = 6").is_err());
        assert!(toml::from_str::<Config>("[notify]\nerror_priority = \"loud\"").is_err());
        assert!(toml::from_str::<Config>("[notify]\nbogus = 1").is_err());

        // The environment replaces what the file says; blank values don't count.
        let env: std::collections::HashMap<&str, &str> = [
            ("SPINDLE_NOTIFY_URL", "http://ntfy"),
            ("SPINDLE_NOTIFY_TOPIC", " "),
            ("SPINDLE_NOTIFY_TOKEN", " tk_secret\n"),
            ("SPINDLE_NOTIFY_LINK", "https://disks.example.org"),
        ]
        .into();
        config.apply_env_from(|name| env.get(name).map(|v| (*v).to_owned()));
        let notify = &config.notify;
        assert_eq!(notify.url.as_deref(), Some("http://ntfy"));
        assert_eq!(notify.topic, "disks");
        assert_eq!(notify.token.as_deref(), Some("tk_secret"));
        assert_eq!(
            notify.token_file.as_deref(),
            Some(std::path::Path::new("/run/secrets/ntfy"))
        );
        assert_eq!(notify.link.as_deref(), Some("https://disks.example.org"));
    }
}

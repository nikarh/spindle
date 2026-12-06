//! The `io.spindle.Agent` interface: its types, calls, errors and a blocking client.

use std::collections::BTreeMap;
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::wire::{self, Call, Reply};

pub const INTERFACE: &str = "io.spindle.Agent";
/// The interface in Varlink's IDL, for `org.varlink.service.GetInterfaceDescription`.
pub const DESCRIPTION: &str = include_str!("io.spindle.Agent.varlink");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    pub name: String,
    pub rotational: bool,
    pub sectors: i64,
    pub logical_block_size: i64,
    /// Its WWN (`wwn-0x5000c500a1b2c3d4`), known without waking a sleeping disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wwn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub devid: i64,
    /// The block device btrfs uses: a disk (`sda`) or a partition of one (`sdb2`).
    pub name: String,
    /// The disk it is on (`sdb` for `sdb2`).
    pub disk: String,
    /// Error counters by btrfs' names (`corruption_errs`).
    pub errors: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filesystem {
    pub fsid: String,
    pub label: String,
    pub mountpoint: Option<String>,
    pub members: Vec<Member>,
    pub used: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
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

/// btrfs-progs' status file of a filesystem's scrub.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubFile {
    /// By devid.
    pub devices: BTreeMap<String, DeviceScrub>,
    /// When the file was last written, unix seconds.
    pub updated: i64,
}

impl ScrubFile {
    #[must_use]
    pub fn started(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.started)
            .min()
            .unwrap_or_default()
    }

    #[must_use]
    pub fn finished(&self) -> bool {
        !self.devices.is_empty() && self.devices.values().all(|d| d.finished)
    }

    #[must_use]
    pub fn canceled(&self) -> bool {
        self.devices.values().any(|d| d.canceled)
    }

    #[must_use]
    pub fn duration(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.duration)
            .max()
            .unwrap_or_default()
    }

    #[must_use]
    pub fn bytes_done(&self) -> i64 {
        self.devices
            .values()
            .map(|d| d.data_bytes_scrubbed + d.tree_bytes_scrubbed)
            .sum()
    }

    #[must_use]
    pub fn sum(&self, f: impl Fn(&DeviceScrub) -> i64) -> i64 {
        self.devices.values().map(f).sum()
    }

    /// One device's part, by devid.
    #[must_use]
    pub fn device(&self, devid: i64) -> Option<&DeviceScrub> {
        self.devices.get(&devid.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub success: bool,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubState {
    /// A scrub the agent started runs now: one it started before it restarted shows in `kernel` and `file` only.
    pub running: bool,
    pub exited: Option<Exit>,
    pub file: Option<ScrubFile>,
    /// The progress of the scrub the kernel runs now, whoever started it, since it last started or resumed (devices
    /// only, without times); `None` when it runs none.
    #[serde(default)]
    pub kernel: Option<ScrubFile>,
    /// The latest start and the latest end of each device's scrub in the kernel's log: when a scrub something else
    /// runs started, and how a scrub ended that btrfs-progs didn't record (its process was gone).
    #[serde(default)]
    pub kernel_log: Vec<ScrubLog>,
}

/// What the kernel logged of a device's scrub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrubLog {
    pub devid: i64,
    /// Unix seconds.
    pub at: i64,
    /// For an end, its status: 0 finished, -125 (`ECANCELED`) canceled, another errno failed. `None` for a start.
    pub status: Option<i64>,
}

/// A disk's power state, as ATA CHECK POWER MODE says it: whether it spins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    Active,
    /// Spinning, with parts of it powered down (some idle modes also unload the heads or slow down).
    Idle,
    /// Spun down.
    Standby,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestKind {
    Short,
    Long,
    Conveyance,
    Selective,
}

/// A call of the interface, as it is on the wire: `{"method": "io.spindle.Agent.X", "parameters": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "parameters", deny_unknown_fields)]
pub enum Method {
    #[serde(rename = "io.spindle.Agent.Inventory")]
    Inventory {},
    #[serde(rename = "io.spindle.Agent.ReadSmart")]
    ReadSmart {
        disk: String,
        /// Read a sleeping disk too, waking it. Left out when false, so agents from before it still understand.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wake: bool,
    },
    #[serde(rename = "io.spindle.Agent.ReadProgress")]
    ReadProgress { disk: String },
    #[serde(rename = "io.spindle.Agent.PowerStates")]
    PowerStates {},
    #[serde(rename = "io.spindle.Agent.StartTest")]
    StartTest {
        disk: String,
        kind: TestKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        first: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last: Option<i64>,
    },
    #[serde(rename = "io.spindle.Agent.AbortTest")]
    AbortTest { disk: String },
    #[serde(rename = "io.spindle.Agent.StartScrub")]
    StartScrub { fsid: String, resume: bool },
    #[serde(rename = "io.spindle.Agent.CancelScrub")]
    CancelScrub { fsid: String },
    #[serde(rename = "io.spindle.Agent.ScrubStatus")]
    ScrubStatus { fsid: String },
}

impl Method {
    /// Reads a call's method and parameters. `Err` with the reason when they don't fit the interface.
    pub fn from_call(call: &Call) -> Result<Self, String> {
        let mut object = Map::new();
        object.insert("method".to_owned(), Value::from(call.method.clone()));
        object.insert(
            "parameters".to_owned(),
            Value::Object(call.parameters.clone()),
        );
        serde_json::from_value(Value::Object(object)).map_err(|e| e.to_string())
    }

    /// The names of the methods, as `io.spindle.Agent.X`.
    pub const NAMES: &[&str] = &[
        "io.spindle.Agent.Inventory",
        "io.spindle.Agent.ReadSmart",
        "io.spindle.Agent.ReadProgress",
        "io.spindle.Agent.PowerStates",
        "io.spindle.Agent.StartTest",
        "io.spindle.Agent.AbortTest",
        "io.spindle.Agent.StartScrub",
        "io.spindle.Agent.CancelScrub",
        "io.spindle.Agent.ScrubStatus",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    pub disks: Vec<Disk>,
    pub filesystems: Vec<Filesystem>,
    /// The host's name; agents from before it leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// What `org.varlink.service.GetInfo` answers, as far as Spindle reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub output: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerStates {
    /// By kernel name; disks whose state the agent can't tell are left out.
    pub disks: BTreeMap<String, Power>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: ScrubState,
}

/// The interface's errors, as they are on the wire: `{"error": "io.spindle.Agent.X", "parameters": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "error", content = "parameters")]
pub enum AgentError {
    #[serde(rename = "io.spindle.Agent.UnknownDisk")]
    UnknownDisk { disk: String },
    #[serde(rename = "io.spindle.Agent.UnknownFilesystem")]
    UnknownFilesystem { fsid: String },
    #[serde(rename = "io.spindle.Agent.NotMounted")]
    NotMounted { fsid: String },
    #[serde(rename = "io.spindle.Agent.Busy")]
    Busy { reason: String },
    #[serde(rename = "io.spindle.Agent.InvalidRange")]
    InvalidRange { first: i64, last: i64, sectors: i64 },
    #[serde(rename = "io.spindle.Agent.Failed")]
    Failed { message: String },
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownDisk { disk } => write!(f, "the agent knows no disk {disk}"),
            Self::UnknownFilesystem { fsid } => write!(f, "the agent knows no filesystem {fsid}"),
            Self::NotMounted { fsid } => write!(f, "filesystem {fsid} isn't mounted"),
            Self::Busy { reason } => f.write_str(reason),
            Self::InvalidRange {
                first,
                last,
                sectors,
            } => write!(
                f,
                "sectors {first}-{last} aren't within the disk's {sectors}"
            ),
            Self::Failed { message } => f.write_str(message),
        }
    }
}

impl AgentError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
        }
    }
}

/// What can go wrong with a call.
#[derive(Debug)]
pub enum Error {
    /// The socket couldn't be reached or the connection broke.
    Io(io::Error),
    /// The agent answered something this interface doesn't have.
    Protocol(String),
    /// The agent's own error.
    Agent(AgentError),
    /// An error of another interface (`org.varlink.service.*`).
    Remote { error: String, parameters: Value },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Protocol(e) => write!(f, "unexpected answer from the agent: {e}"),
            Self::Agent(e) => write!(f, "{e}"),
            Self::Remote { error, parameters } => write!(f, "{error} {parameters}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Talks to the agent: one connection per call, blocking.
#[derive(Debug, Clone)]
pub struct Client {
    pub socket: PathBuf,
}

/// How long a call may take: smartctl may wait for a disk to spin up, the agent gives it two minutes.
const CALL_TIMEOUT: Duration = Duration::from_mins(3);

impl Client {
    pub fn new(socket: impl AsRef<Path>) -> Self {
        Self {
            socket: socket.as_ref().to_owned(),
        }
    }

    /// Makes a call and reads its reply.
    pub fn call<T: DeserializeOwned>(&self, method: &Method) -> Result<T, Error> {
        self.send(method)
    }

    /// The agent's version, from `org.varlink.service.GetInfo`, which every agent answers.
    pub fn info(&self) -> Result<Info, Error> {
        self.send(&serde_json::json!({"method": "org.varlink.service.GetInfo"}))
    }

    fn send<T: DeserializeOwned>(&self, method: &impl Serialize) -> Result<T, Error> {
        let stream = UnixStream::connect(&self.socket)?;
        stream.set_read_timeout(Some(CALL_TIMEOUT))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut writer = &stream;
        wire::write_message(&mut writer, method)?;
        let mut reader = BufReader::new(&stream);
        let bytes = wire::read_message(&mut reader, wire::MAX_REPLY)?.ok_or_else(|| {
            Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the agent closed the connection without a reply",
            ))
        })?;
        let reply: Reply =
            serde_json::from_slice(&bytes).map_err(|e| Error::Protocol(e.to_string()))?;
        if let Some(error) = reply.error {
            let parameters = Value::Object(reply.parameters);
            if error.starts_with(INTERFACE) {
                let mut object = Map::new();
                object.insert("error".to_owned(), Value::from(error.clone()));
                object.insert("parameters".to_owned(), parameters.clone());
                if let Ok(e) = serde_json::from_value(Value::Object(object)) {
                    return Err(Error::Agent(e));
                }
            }
            return Err(Error::Remote { error, parameters });
        }
        serde_json::from_value(Value::Object(reply.parameters))
            .map_err(|e| Error::Protocol(e.to_string()))
    }

    pub fn inventory(&self) -> Result<Inventory, Error> {
        self.call(&Method::Inventory {})
    }

    pub fn read_smart(&self, disk: &str, wake: bool) -> Result<String, Error> {
        self.call::<Output>(&Method::ReadSmart {
            disk: disk.to_owned(),
            wake,
        })
        .map(|o| o.output)
    }

    pub fn read_progress(&self, disk: &str) -> Result<String, Error> {
        self.call::<Output>(&Method::ReadProgress {
            disk: disk.to_owned(),
        })
        .map(|o| o.output)
    }

    /// Whether each rotational disk spins. `None` from an agent from before the call.
    pub fn power_states(&self) -> Result<Option<BTreeMap<String, Power>>, Error> {
        match self.call::<PowerStates>(&Method::PowerStates {}) {
            Ok(states) => Ok(Some(states.disks)),
            Err(Error::Remote { error, .. }) if error == wire::METHOD_NOT_FOUND => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn start_test(
        &self,
        disk: &str,
        kind: TestKind,
        range: Option<(i64, i64)>,
    ) -> Result<String, Error> {
        self.call::<Output>(&Method::StartTest {
            disk: disk.to_owned(),
            kind,
            first: range.map(|r| r.0),
            last: range.map(|r| r.1),
        })
        .map(|o| o.output)
    }

    pub fn abort_test(&self, disk: &str) -> Result<String, Error> {
        self.call::<Output>(&Method::AbortTest {
            disk: disk.to_owned(),
        })
        .map(|o| o.output)
    }

    pub fn start_scrub(&self, fsid: &str, resume: bool) -> Result<(), Error> {
        self.call::<Empty>(&Method::StartScrub {
            fsid: fsid.to_owned(),
            resume,
        })
        .map(|_| ())
    }

    pub fn cancel_scrub(&self, fsid: &str) -> Result<(), Error> {
        self.call::<Empty>(&Method::CancelScrub {
            fsid: fsid.to_owned(),
        })
        .map(|_| ())
    }

    pub fn scrub_status(&self, fsid: &str) -> Result<ScrubState, Error> {
        self.call::<Status>(&Method::ScrubStatus {
            fsid: fsid.to_owned(),
        })
        .map(|s| s.state)
    }
}

/// The reply to an `io.spindle.Agent` call that ended in an error.
#[must_use]
pub fn error_reply(error: &AgentError) -> Reply {
    match serde_json::to_value(error) {
        Ok(Value::Object(mut object)) => {
            let parameters = match object.remove("parameters") {
                Some(Value::Object(p)) => p,
                _ => Map::new(),
            };
            Reply {
                parameters,
                error: object
                    .remove("error")
                    .and_then(|e| e.as_str().map(str::to_owned)),
                continues: false,
            }
        }
        _ => Reply::error("io.spindle.Agent.Failed", Map::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_on_the_wire() {
        let call = Method::StartTest {
            disk: "sda".to_owned(),
            kind: TestKind::Selective,
            first: Some(0),
            last: Some(99),
        };
        assert_eq!(
            serde_json::to_string(&call).unwrap(),
            r#"{"method":"io.spindle.Agent.StartTest","parameters":{"disk":"sda","kind":"selective","first":0,"last":99}}"#
        );
        let call: Call =
            serde_json::from_str(r#"{"method":"io.spindle.Agent.Inventory"}"#).unwrap();
        assert_eq!(Method::from_call(&call).unwrap(), Method::Inventory {});
        let call: Call = serde_json::from_str(
            r#"{"method":"io.spindle.Agent.ReadSmart","parameters":{"disk":1}}"#,
        )
        .unwrap();
        assert!(Method::from_call(&call).is_err());
        let call: Call = serde_json::from_str(
            r#"{"method":"io.spindle.Agent.ReadSmart","parameters":{"disk":"sda","path":"/etc/shadow"}}"#,
        )
        .unwrap();
        assert!(Method::from_call(&call).is_err());
        let reply = PowerStates {
            disks: BTreeMap::from([("sda".to_owned(), Power::Standby)]),
        };
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"disks":{"sda":"standby"}}"#
        );
    }

    #[test]
    fn errors_on_the_wire() {
        let reply = error_reply(&AgentError::UnknownDisk {
            disk: "sdz".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&reply).unwrap(),
            r#"{"parameters":{"disk":"sdz"},"error":"io.spindle.Agent.UnknownDisk"}"#
        );
    }

    #[test]
    fn every_method_is_described() {
        for name in Method::NAMES {
            let short = name.rsplit('.').next().unwrap();
            assert!(DESCRIPTION.contains(&format!("method {short}(")), "{name}");
        }
    }
}

//! Types of the UI's WebSocket RPC protocol, shared with the frontend.
//!
//! `cargo test` exports them as TypeScript into `web/src/api/generated/` (see `mise run bindings`).
//!
//! # Protocol
//!
//! The client sends text frames that are either a single [`Request`] or a JSON array of them. Every request carries
//! a client-chosen `id`, and the requests of one frame run concurrently: each gets its own response, a
//! [`ServerMessage::Result`] or [`ServerMessage::Error`] with the same `id`, as soon as it completes.
//!
//! A `*.subscribe` call answers with a `null` result and then pushes [`ServerMessage::Event`]s tagged with the
//! subscribing request's `id` until the client sends `unsubscribe` with that id, or disconnects.
//!
//! A client that offers the `spindle.deflate` subprotocol gets messages of [`DEFLATE_MIN`] bytes and more as binary
//! frames, compressed with zlib (RFC 1950), which browsers inflate natively (`DecompressionStream("deflate")`).
//!
//! Times are unix seconds.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[cfg(test)]
use ts_rs::TS;

use crate::health::{Finding, Level};
use crate::metadata::{Display, Ideal, Kind, Threshold};

/// The subprotocol by which a client asks for compressed messages.
pub const DEFLATE_PROTOCOL: &str = "spindle.deflate";
/// Messages from this size (serialized) on are compressed, for a client that asked.
pub const DEFLATE_MIN: usize = 1024;

/// One call from the client: a method and its parameters.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct Request {
    pub id: String,
    #[serde(flatten)]
    pub call: Call,
}

/// Every method the server implements, with its parameters.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
#[serde(tag = "method", content = "params")]
pub enum Call {
    /// Result: [`Overview`].
    #[serde(rename = "overview.get")]
    OverviewGet,
    /// Result: `null`, then [`Overview`] events: at once, and whenever something changes.
    #[serde(rename = "overview.subscribe")]
    OverviewSubscribe,
    /// Result: [`DeviceDetail`].
    #[serde(rename = "device.get")]
    DeviceGet(IdParams),
    /// Result: `Series[]`, one per key asked for.
    #[serde(rename = "device.history")]
    DeviceHistory(HistoryParams),
    /// Result: `null`. Makes what the disk shows now its baseline: only change after this counts.
    #[serde(rename = "device.acknowledge")]
    DeviceAcknowledge(AcknowledgeParams),
    /// Result: `null`, once the disk accepted the test.
    #[serde(rename = "device.test")]
    DeviceTest(TestParams),
    /// Result: `null`.
    #[serde(rename = "device.testAbort")]
    DeviceTestAbort(IdParams),
    /// Result: `null`. Forgets a disk that is gone, with its history.
    #[serde(rename = "device.forget")]
    DeviceForget(IdParams),
    /// Result: [`FilesystemDetail`].
    #[serde(rename = "filesystem.get")]
    FilesystemGet(IdParams),
    /// Result: `null`, once the scrub started.
    #[serde(rename = "scrub.start")]
    ScrubStart(IdParams),
    /// Result: `null`. Pauses the running scrub of a filesystem, to be resumed with `scrub.resume`.
    #[serde(rename = "scrub.pause")]
    ScrubPause(IdParams),
    /// Result: `null`, once the paused scrub of a filesystem runs again.
    #[serde(rename = "scrub.resume")]
    ScrubResume(IdParams),
    /// Result: `null`. Stops the running or paused scrub of a filesystem for good.
    #[serde(rename = "scrub.cancel")]
    ScrubCancel(IdParams),
    /// Result: `null`. Asks a scheduled task to run before it is due: in its next hours, once nothing holds it back
    /// (`early: false` takes the request back).
    #[serde(rename = "schedule.runEarly")]
    ScheduleRunEarly(RunEarlyParams),
    /// Result: `Event[]`, newest first.
    #[serde(rename = "events.list")]
    EventsList(EventsParams),
    /// Result: `null`. Ends the subscription started by the request with this id.
    #[serde(rename = "unsubscribe")]
    Unsubscribe(UnsubscribeParams),
}

/// A message from the server.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ServerMessage {
    Result {
        id: String,
        #[cfg_attr(test, ts(type = "unknown"))]
        result: serde_json::Value,
    },
    Error {
        /// `null` when the frame couldn't be parsed far enough to know the request's id.
        id: Option<String>,
        error: RpcError,
    },
    Event {
        id: String,
        #[cfg_attr(test, ts(type = "unknown"))]
        event: serde_json::Value,
    },
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// The frame or the parameters are malformed.
    BadRequest,
    NotFound,
    /// The request is valid but can't be done now (a test already running, a scrub of an unmounted filesystem).
    Conflict,
    Internal,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct IdParams {
    pub id: i64,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct UnsubscribeParams {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct HistoryParams {
    pub id: i64,
    pub keys: Vec<String>,
    /// From this time on (with the value that held at that time). Default: everything.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub from: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct AcknowledgeParams {
    pub id: i64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct TestParams {
    pub id: i64,
    /// `short`, `long` (the disk's extended self-test, in one run), `conveyance`, or `segments`: the disk's extended
    /// self-test in segments under way goes on where it got to, or a new one starts, read now to its end as one
    /// selective self-test that the schedule's hours don't stop. Stopped, it keeps what it read and goes on from there.
    pub kind: String,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
pub struct RunEarlyParams {
    /// `short`, `long` or `scrub`, as in [`Planned`].
    pub task: String,
    /// The disk's id (`short`, `long`) or the filesystem's (`scrub`).
    pub id: i64,
    pub early: bool,
}

#[derive(Debug, Deserialize, Default)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "rpc.ts"))]
#[serde(rename_all = "camelCase")]
pub struct EventsParams {
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub device_id: Option<i64>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub filesystem_id: Option<i64>,
    /// Where the page starts: the `nextCursor` of the page before it. Without it, the newest events.
    #[serde(default)]
    #[cfg_attr(test, ts(optional, type = "string"))]
    pub cursor: Option<Cursor>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub limit: Option<i64>,
}

/// A page of events, newest first.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    pub events: Vec<Event>,
    /// Where the next (older) page starts, for `cursor`; `null` when this page is the last.
    #[cfg_attr(test, ts(type = "string | null"))]
    pub next_cursor: Option<Cursor>,
}

/// A place in the list of events, which is ordered by time and then by id, both descending: the last event of a page,
/// after which the next page starts. Many events can share a time, so the id makes it exact: no event is left out or
/// shown twice from one page to the next. Written `<ts>-<id>`; a client only hands back what it was given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub ts: i64,
    pub id: i64,
}

impl std::fmt::Display for Cursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.ts, self.id)
    }
}

impl std::str::FromStr for Cursor {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (ts, id) = s.split_once('-').ok_or(())?;
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(ts) || !digits(id) {
            return Err(());
        }
        Ok(Self {
            ts: ts.parse().map_err(|_| ())?,
            id: id.parse().map_err(|_| ())?,
        })
    }
}

impl Serialize for Cursor {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Cursor {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        s.parse()
            .map_err(|()| serde::de::Error::custom("not a cursor of the list of events"))
    }
}

/// The start page: every disk and filesystem, and what is planned.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    /// The server's version: `0.2.0`, or `0.2.0-dev.205+abc1234` for a build of main.
    pub version: String,
    pub now: i64,
    pub devices: Vec<DeviceSummary>,
    pub filesystems: Vec<FilesystemSummary>,
    pub schedule: Vec<Planned>,
    pub settings: Settings,
    pub agent: AgentStatus,
    /// What runs now: scrubs (running or paused) first, then self-tests, then paused extended self-tests in segments.
    pub jobs: Vec<Job>,
}

/// A scrub that runs or is paused, a self-test that runs, or an extended self-test in segments between its segments.
#[derive(Debug, Serialize, Clone, PartialEq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// `scrub`, `pass` (an extended self-test in segments under way with no segment running: paused until its next
    /// hours), or the self-test's kind: `short`, `long`, `selective` (a segment of an extended self-test) or `unknown`
    /// (found running, started by something else).
    pub kind: String,
    pub device_id: Option<i64>,
    pub filesystem_id: Option<i64>,
    /// The disks it reads: a self-test's disk, a scrub's filesystem's.
    pub disks: Vec<JobDisk>,
    /// The disk's kernel name, or the filesystem's label.
    pub subject: String,
    /// `schedule`, `manual`, `external` (a scrub something else started) or `drive` (a test the disk's log shows).
    pub origin: String,
    pub started_at: i64,
    /// A paused scrub or extended self-test in segments: who paused it, `schedule` (its hours ended, or between
    /// segments) or `user`.
    pub paused_by: Option<String>,
    /// Percent done, as far as known: exact from bytes or sectors read (a scrub, a segment, an extended self-test in
    /// segments); for a whole short, long or conveyance self-test, which the disk reports in steps of ten, estimated
    /// from the time since it started and the time the disk says it takes, within the step (`estimated`). The UI shows
    /// it to one decimal.
    pub percent: Option<f64>,
    /// `percent` is an estimate (see there).
    pub estimated: bool,
    /// What the estimate is made of, for the UI to move it on between updates: the step the disk reports and how
    /// long it says the test takes.
    pub estimate: Option<Estimate>,
    /// A scrub's bytes read and to read.
    pub bytes_done: i64,
    pub bytes_total: i64,
    /// The sectors a segment of an extended self-test reads.
    pub first_lba: Option<i64>,
    pub last_lba: Option<i64>,
    /// A self-test whose disk sleeps: it isn't woken to be read, so its progress is as of `read_at`.
    pub asleep: bool,
    /// When the disk was last read awake.
    pub read_at: Option<i64>,
    /// A long job (a scrub, an extended self-test or a segment of one): no other one starts on its disks while it runs.
    pub long: bool,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct JobDisk {
    pub id: i64,
    pub name: String,
}

/// The schedule's defaults (disks and filesystems may have their own: see [`Planned`]).
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Seconds between readings.
    pub interval: i64,
    /// Seconds between short tests of a disk; `null`: off.
    pub short_every: Option<i64>,
    /// Seconds between extended self-tests of a disk; `null`: off.
    pub long_every: Option<i64>,
    pub scrub_every: Option<i64>,
    /// Local hours in which scheduled work runs, `start-end`.
    pub hours: String,
    /// The time zone of those hours.
    pub time_zone: String,
    /// Seconds a rise stays a warning.
    pub recent: i64,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct DeviceSummary {
    pub id: i64,
    pub ident: String,
    /// The kernel name it has (or had, when last seen): `sda`.
    pub name: String,
    pub model: String,
    pub family: String,
    pub serial: String,
    /// `ata`, `nvme` or `scsi`.
    pub protocol: String,
    pub capacity: i64,
    /// 0 for solid state, revolutions per minute otherwise.
    pub rotation: Option<i64>,
    pub first_seen: i64,
    pub last_seen: i64,
    /// When it was last read (or found asleep).
    pub last_read: Option<i64>,
    /// `ok`, `standby` (asleep: not woken to be read), `error` or `missing`.
    pub state: String,
    pub temperature: Option<i64>,
    pub power_on_hours: Option<i64>,
    pub level: Level,
    pub findings: Vec<Finding>,
    pub filesystems: Vec<FilesystemRef>,
    /// The self-test running now, if any.
    pub test: Option<SelfTest>,
    pub acknowledged: Option<Acknowledgement>,
    /// Acknowledging would quiet or soften a finding: otherwise there is nothing to acknowledge.
    pub acknowledgeable: bool,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct FilesystemRef {
    pub id: i64,
    pub label: String,
    pub devid: i64,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Acknowledgement {
    pub id: i64,
    pub ts: i64,
    pub note: String,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct SelfTest {
    pub id: i64,
    /// `short`, `long`, `selective` (a segment of an extended self-test) or `unknown`.
    pub kind: String,
    /// `schedule`, `manual` or `drive` (found in the disk's log: started by something else).
    pub origin: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// `running`, `passed`, `failed`, `aborted`, `interrupted`, `unknown`.
    pub status: String,
    pub message: String,
    pub remaining: Option<i64>,
    pub lifetime_hours: Option<i64>,
    pub failing_lba: Option<i64>,
    /// The start time is reckoned from the disk's power-on hours, not known.
    pub approximate: bool,
    /// The sectors a selective test reads.
    pub first_lba: Option<i64>,
    pub last_lba: Option<i64>,
}

/// One value of a disk, as it is now and how it changed.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Attribute {
    pub key: String,
    pub name: String,
    pub description: String,
    pub kind: Kind,
    pub ideal: Ideal,
    pub critical: bool,
    /// Which number to chart: the raw value, or the normalized one (vendor raw values that mean nothing alone).
    pub display: Display,
    pub unit: Option<String>,
    /// The normalized value (ATA: 1-253, higher is better), its worst and the manufacturer's threshold.
    pub value: Option<i64>,
    pub worst: Option<i64>,
    pub thresh: Option<i64>,
    pub raw: Option<i64>,
    pub raw_string: Option<String>,
    /// The number compared and charted: the raw value, decoded where the vendor packs it.
    pub current: Option<i64>,
    /// `past` or `now`, when it fell to the manufacturer's threshold.
    pub when_failed: Option<String>,
    /// Its value at the baseline (the last acknowledgement, or the first reading).
    pub baseline: Option<i64>,
    /// When the number last changed.
    pub changed_at: Option<i64>,
    /// When it last rose after the baseline.
    pub rose_at: Option<i64>,
    /// How many stored changes it has (more than one: there is something to chart).
    pub changes: i64,
    /// Backblaze's annual failure rate for disks with this value, if known.
    pub failure_rate: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thresholds: Vec<Threshold>,
    /// The ratings of other attributes that read the same thing, folded into this one.
    pub also: Vec<Rating>,
    /// The keys folded into this one (with or without a rating): findings about them are about it.
    pub folded: Vec<String>,
}

/// Another attribute's rating, of the same thing as the one it is folded into (ATA 190's of the temperature, beside
/// 194's).
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Rating {
    pub key: String,
    pub name: String,
    pub value: Option<i64>,
    pub worst: Option<i64>,
    pub thresh: Option<i64>,
    pub when_failed: Option<String>,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct DeviceDetail {
    pub device: DeviceSummary,
    pub firmware: String,
    pub attributes: Vec<Attribute>,
    /// Newest first.
    pub tests: Vec<SelfTest>,
    /// Newest first.
    pub acknowledgements: Vec<Acknowledgement>,
    /// How long its self-tests take, minutes, as the disk says.
    pub short_minutes: Option<i64>,
    pub long_minutes: Option<i64>,
    pub conveyance_minutes: Option<i64>,
    /// The disk runs selective self-tests: its extended self-test can go in segments (`device.test`, `segments`).
    pub selective: bool,
    /// The disk runs the conveyance self-test.
    pub conveyance: bool,
    pub schedule: Vec<Planned>,
    /// What Backblaze's drive statistics say about disks like this one: ATA disks only.
    pub backblaze: Option<Backblaze>,
}

/// Backblaze's figures for a disk. They inform; they never set a disk's status.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Backblaze {
    /// The disk's model in Backblaze's data (same model number, kind and capacity), if Backblaze runs it.
    pub model: Option<BackblazeModel>,
    /// `hdd` or `ssd`: all of Backblaze's hard disks or SSDs, for what the model has no figures of, and for
    /// everything when no model matched.
    pub pool: String,
    /// Why no model matched.
    pub unmatched: Option<String>,
    /// The year the disk went into service, estimated: its earliest reading less its power-on hours.
    pub service_year: Option<i32>,
    /// The model's drives that went into service that year.
    pub cohort: Option<BackblazeRate>,
    /// The disk's values decoded as Backblaze's are, and how drives with such values failed.
    pub measures: Vec<BackblazeMeasure>,
    /// What the failed drives showed before they failed: the model's, or the pool's.
    pub before_failure: BackblazeBefore,
    pub before_failure_pooled: bool,
    /// Per SMART attribute the disk reports and the model has figures of: how drives with values like the disk's
    /// failed. Empty without a model.
    pub attributes: Vec<BackblazeAttribute>,
    pub source: BackblazeSource,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeModel {
    /// The model number matched on.
    pub key: String,
    /// How Backblaze writes it.
    pub names: Vec<String>,
    pub capacity: i64,
    /// Every drive of the model.
    pub rate: BackblazeRate,
    /// When Backblaze ran it.
    pub first_day: String,
    pub last_day: String,
}

/// An annualized failure rate: failures / drive days × 365, with its 95% interval (Poisson).
#[derive(Debug, Serialize, Clone, PartialEq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeRate {
    pub drives: Option<i64>,
    pub drive_days: i64,
    pub failures: i64,
    /// Fractions: 0.012 is 1.2% a year.
    pub afr: f64,
    pub low: f64,
    pub high: f64,
}

/// What a measure says about a drive.
#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub enum BackblazeGroup {
    /// The surface: sectors that couldn't be read or were replaced.
    Media,
    /// The link to the host: cable, connector, controller.
    Interface,
    /// Heads, motor, the sealed enclosure.
    Mechanical,
    /// How much and how the drive was used: age, temperature, cycles, data moved.
    Usage,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeMeasure {
    /// drive-failure-stats' name: `pending_sectors`.
    pub name: String,
    pub group: BackblazeGroup,
    pub unit: String,
    /// The disk's attribute it is decoded from (`ata.197`); `null` for one computed from others.
    pub key: Option<String>,
    /// The disk's value, decoded.
    pub value: i64,
    /// The range it is in: `low` to `high` (`null`: and up).
    pub low: i64,
    pub high: Option<i64>,
    /// Drives while in that range; `null`: none were.
    pub rate: Option<BackblazeRate>,
    /// What it is compared with: drives at 0 (error counts) or all drives (`zero` false).
    pub reference: Option<BackblazeRate>,
    pub zero: bool,
    /// From all hard disks or SSDs: the model has no figures of it.
    pub pooled: bool,
    /// Its rate is well above the reference: at least twice it, and the interval clear of it.
    pub stands_out: bool,
}

/// Of the drives that failed: how many showed media, interface or mechanical trouble.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeBefore {
    pub failures: i64,
    /// Had no media, interface or mechanical values at all on their last day.
    pub no_smart: i64,
    /// Had a value above zero in the group on their last day.
    pub present: BackblazeSigns,
    /// Had values from at least 30 days before.
    pub with_history: i64,
    /// Of those: a value of the group rose since then.
    pub rose: BackblazeSigns,
}

#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeSigns {
    pub media: i64,
    pub interface: i64,
    pub mechanical: i64,
    /// In no group.
    pub none: i64,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeAttribute {
    /// `ata.5`.
    pub key: String,
    pub group: BackblazeGroup,
    /// How the raw value is decoded before it is bucketed, as drive-failure-stats names it: `celsius`, `hours`,
    /// `low32`, `raw`, …
    pub decoding: String,
    /// The bucket of the decoded raw value (by value for `celsius` and `percent`, else in powers of two; `null`
    /// when it decodes to nothing) and of the normalized value (tens).
    pub raw: Option<BackblazeBucket>,
    pub normalized: Option<BackblazeBucket>,
    /// A bucket's rate is well above the model's: at least twice it, and the interval clear of it.
    pub stands_out: bool,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeBucket {
    /// The bucket's values, decoded: `low` to `high`.
    pub low: i64,
    pub high: i64,
    /// Drives with a value in it; `null`: none of the model's ever had one.
    pub rate: Option<BackblazeRate>,
    /// The share of the model's drive days spent in it.
    pub share: f64,
    pub stands_out: bool,
}

/// Where the figures come from, for the line under each of them.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct BackblazeSource {
    pub name: String,
    pub url: String,
    pub attribution: String,
    pub terms: String,
    pub first_day: String,
    pub last_day: String,
    /// The drive-failure-stats release.
    pub tag: String,
}

/// A key's changes over time: `[time, number, normalized value]`, oldest first. The last point holds until
/// `until` (the latest reading).
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Series {
    pub key: String,
    pub points: Vec<(i64, Option<i64>, Option<i64>)>,
    /// Points that came from an import.
    pub imported: Vec<i64>,
    pub until: Option<i64>,
    pub acknowledgements: Vec<i64>,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub devid: i64,
    /// The block device btrfs uses (`sdb2`).
    pub name: String,
    pub device_id: Option<i64>,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct FilesystemSummary {
    pub id: i64,
    pub fsid: String,
    pub label: String,
    pub mountpoint: String,
    pub members: Vec<Member>,
    /// Bytes a scrub reads (used, every copy counted).
    pub used: i64,
    pub present: bool,
    pub level: Level,
    pub findings: Vec<Finding>,
    /// The latest scrub, running or not, however it ended.
    pub scrub: Option<Scrub>,
    /// The latest scrub that read the whole filesystem (errors found or not): its last scrub. Scrubs that failed,
    /// were canceled or interrupted don't count.
    pub completed: Option<Scrub>,
    /// The latest scrub that read anything: the errors found are its.
    #[serde(skip)]
    #[cfg_attr(test, ts(skip))]
    pub checked: Option<Scrub>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct ScrubErrors {
    pub read_errors: i64,
    pub csum_errors: i64,
    pub verify_errors: i64,
    pub super_errors: i64,
    pub uncorrectable_errors: i64,
    pub corrected_errors: i64,
}

impl ScrubErrors {
    pub fn total(&self) -> i64 {
        self.read_errors + self.csum_errors + self.verify_errors + self.super_errors
    }
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Scrub {
    pub id: i64,
    /// `schedule`, `manual` or `external` (found in btrfs' status file: started by something else).
    pub origin: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// `running`, `paused`, `finished`, `canceled`, `interrupted`, `failed`; `ended` for one run outside Spindle
    /// (whether it read everything isn't known).
    pub status: String,
    /// Who paused it: `schedule` (resumed in its next hours) or `user`.
    pub paused_by: Option<String>,
    pub bytes_total: i64,
    pub bytes_done: i64,
    pub errors: ScrubErrors,
    /// By devid.
    pub per_device: BTreeMap<String, ScrubErrors>,
    pub message: String,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct FilesystemDetail {
    pub filesystem: FilesystemSummary,
    /// Newest first.
    pub scrubs: Vec<Scrub>,
    pub schedule: Vec<Planned>,
}

/// A scheduled task: when it last ran, when it is due, and what holds it back.
#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Planned {
    /// `short`, `long` or `scrub`.
    pub task: String,
    pub device_id: Option<i64>,
    pub filesystem_id: Option<i64>,
    pub subject: String,
    /// Seconds between runs; `null`: not scheduled (shown while one is under way).
    pub every: Option<i64>,
    /// Local hours it runs in, `start-end`.
    pub hours: String,
    pub last: Option<i64>,
    /// When it is due (it may start once due, in its hours).
    pub due: i64,
    /// The earliest time it may start or go on: due, moved into its hours.
    pub next: i64,
    pub running: bool,
    /// A scrub paused (until its next hours, or from the UI), or an extended self-test in segments between segments.
    pub paused: bool,
    /// Percent done of a scrub or extended self-test in segments under way, exact (the UI shows it to one decimal).
    pub progress: Option<f64>,
    /// How it runs, when that needs saying: "In segments over about 4 days".
    pub note: Option<String>,
    /// Why it waits although due (another test, a scrub, the disk is asleep...).
    pub waiting: Option<String>,
    /// How its latest run went, scheduled or not; `null`: it never ran.
    pub last_run: Option<LastRun>,
    /// Asked to run early (`schedule.runEarly`) and not started since: `due` is when that was asked, or earlier.
    pub early: bool,
}

/// The latest run of a planned task, or its latest start when that failed (more recent than any run).
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    pub outcome: Outcome,
    /// When it started, or failed to.
    pub at: i64,
    pub finished_at: Option<i64>,
    /// `false`: the schedule couldn't start it, and `message` says why.
    pub started: bool,
    /// What went wrong or what it found, in a line; empty when there is nothing to say.
    pub message: String,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Running,
    /// Stopped to go on later: a scrub paused, an extended self-test in segments between segments.
    Paused,
    /// Done, and found nothing it couldn't repair.
    Passed,
    /// Failed, found errors it couldn't repair, or didn't start.
    Failed,
    /// Ended before it was done: aborted, canceled, interrupted, or its disk changed.
    Stopped,
}

#[derive(Debug, Serialize, Clone)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: i64,
    pub ts: i64,
    pub device_id: Option<i64>,
    pub filesystem_id: Option<i64>,
    /// `rise`, `threshold`, `status`, `test`, `scrub`, `acknowledge`, `device`.
    pub kind: String,
    pub level: Level,
    pub message: String,
    pub key: Option<String>,
    pub old_value: Option<i64>,
    pub new_value: Option<i64>,
    pub imported: bool,
}

/// A self-test's progress between the disk's steps of ten: `percent` is the time since it started over `seconds`,
/// kept within `bottom..=top`.
#[derive(Debug, Serialize, Clone, Copy, PartialEq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct Estimate {
    pub bottom: f64,
    pub top: f64,
    pub seconds: i64,
}

/// Whether Spindle reaches the host agent, and if not, why.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct AgentStatus {
    /// The agent's socket.
    pub socket: String,
    /// `null`: the agent answers.
    pub problem: Option<AgentProblem>,
    /// Since when it doesn't.
    pub since: Option<i64>,
    /// The agent's version, as it last said it.
    pub version: Option<String>,
}

/// Why Spindle can't reach the agent.
#[derive(Debug, Serialize, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub struct AgentProblem {
    pub kind: AgentProblemKind,
    /// The error as the OS put it.
    pub error: String,
    /// What it means and what to check.
    pub hint: String,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "camelCase")]
pub enum AgentProblemKind {
    /// No socket at the path.
    NotFound,
    /// The socket (or its directory) isn't Spindle's to use.
    PermissionDenied,
    /// A socket file nobody accepts connections on: a stopped agent's.
    Refused,
    /// Connected, but no answer.
    NoAnswer,
    Other,
}

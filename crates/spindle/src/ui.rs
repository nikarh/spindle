//! What the UI's methods do (see [`crate::api`] for the protocol).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use crate::api::{
    Acknowledgement, Attribute, Call, Cursor, DeviceDetail, DeviceSummary, ErrorCode, Event,
    EventsPage, EventsParams, FilesystemDetail, FilesystemRef, FilesystemSummary, Member, Overview,
    Rating, RpcError, Scrub, ScrubErrors, SelfTest, Series, Settings,
};
use crate::app::App;
use crate::db::now;
use crate::drive_stats;
use crate::health::{self, Finding, Input, Level, Point, TestResult};
use crate::metadata::{self, Kind};
use crate::scrub::{Which, latest_scrub};
use crate::smart::TestKind;

fn error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

fn internal(e: impl std::fmt::Display) -> RpcError {
    tracing::error!(error = %e, "A UI call failed");
    error(ErrorCode::Internal, e.to_string())
}

fn json(value: impl Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(value).map_err(internal)
}

#[allow(clippy::too_many_lines, reason = "one arm per method of the protocol")]
pub async fn call(app: &Arc<App>, call: Call) -> Result<Value, RpcError> {
    match call {
        Call::OverviewGet => json(overview(app).await?),
        Call::DeviceGet(p) => json(device(app, p.id).await?),
        Call::DeviceHistory(p) => json(history(app, p.id, &p.keys, p.from).await?),
        Call::DeviceAcknowledge(p) => {
            let ts = now();
            sqlx::query!(
                "INSERT INTO acknowledgements (device_id, ts, note) VALUES (?, ?, ?)",
                p.id,
                ts,
                p.note
            )
            .execute(&app.pool)
            .await
            .map_err(internal)?;
            let message = if p.note.is_empty() {
                "Acknowledged: what the disk shows now is its new baseline".to_owned()
            } else {
                format!("Acknowledged: {}", p.note)
            };
            crate::db::event(
                &app.pool,
                ts,
                Some(p.id),
                None,
                "acknowledge",
                Level::Ok,
                &message,
            )
            .await
            .map_err(internal)?;
            app.notify();
            Ok(Value::Null)
        }
        Call::DeviceTest(p) => {
            let kind = match p.kind.as_str() {
                "segments" => None,
                kind => Some(
                    TestKind::parse(kind)
                        .filter(|k| *k != TestKind::Selective)
                        .ok_or_else(|| {
                            error(
                                ErrorCode::BadRequest,
                                "kind: short, long, conveyance or segments",
                            )
                        })?,
                ),
            };
            app.test_now(p.id, kind)
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::DeviceTestAbort(p) => {
            app.stop_test(p.id)
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::DeviceForget(p) => {
            if app.runtime().disks.values().any(|d| d.id == Some(p.id)) {
                return Err(error(
                    ErrorCode::Conflict,
                    "the disk is present: only gone disks can be forgotten",
                ));
            }
            sqlx::query!("DELETE FROM devices WHERE id = ?", p.id)
                .execute(&app.pool)
                .await
                .map_err(internal)?;
            app.notify();
            Ok(Value::Null)
        }
        Call::FilesystemGet(p) => json(filesystem(app, p.id).await?),
        Call::ScrubStart(p) => {
            app.start_scrub(p.id, "manual")
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::ScrubPause(p) => {
            app.pause_scrub(p.id, "user")
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::ScrubResume(p) => {
            app.resume_scrub(p.id, true)
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::ScrubCancel(p) => {
            app.cancel_scrub(p.id)
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::ScheduleRunEarly(p) => {
            if !matches!(p.task.as_str(), "short" | "long" | "scrub") {
                return Err(error(ErrorCode::BadRequest, "task: short, long or scrub"));
            }
            app.run_early(&p.task, p.id, p.early)
                .await
                .map_err(internal)?;
            app.notify();
            Ok(Value::Null)
        }
        Call::EventsList(p) => json(events(app, &p).await?),
        // Handled by the connection.
        Call::OverviewSubscribe | Call::Unsubscribe(_) => Ok(Value::Null),
    }
}

fn settings(app: &App) -> Settings {
    let secs = |d: std::time::Duration| i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
    let c = &app.config;
    Settings {
        interval: secs(c.smart.interval),
        short_every: c.tests.short.map(secs),
        long_every: c.tests.long.map(secs),
        scrub_every: c.scrub.every.map(secs),
        hours: c.schedule.hours.to_string(),
        time_zone: jiff::tz::TimeZone::system()
            .iana_name()
            .unwrap_or("local time")
            .to_owned(),
        recent: secs(c.health.recent),
    }
}

struct DeviceRow {
    id: i64,
    ident: String,
    protocol: String,
    model: String,
    family: String,
    serial: String,
    capacity: i64,
    rotation: Option<i64>,
    name: String,
    first_seen: i64,
    last_seen: i64,
}

async fn device_rows(app: &App, id: Option<i64>) -> Result<Vec<DeviceRow>, RpcError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", ident, protocol, model, family, serial, capacity, rotation, name, first_seen, last_seen
           FROM devices WHERE ?1 IS NULL OR id = ?1 ORDER BY name, id"#,
        id
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|r| DeviceRow {
            id: r.id,
            ident: r.ident,
            protocol: r.protocol,
            model: r.model,
            family: r.family,
            serial: r.serial,
            capacity: r.capacity,
            rotation: r.rotation,
            name: r.name,
            first_seen: r.first_seen,
            last_seen: r.last_seen,
        })
        .collect())
}

/// Every stored point of a device, by key, oldest first.
async fn points(
    app: &App,
    id: i64,
) -> Result<(BTreeMap<String, Vec<Point>>, HashMap<String, (i64, bool)>), RpcError> {
    let rows = sqlx::query!(
        r#"SELECT key AS "key!", ts AS "ts!", raw, value, worst, thresh, when_failed, raw_string, imported
           FROM points WHERE device_id = ? ORDER BY key, ts"#,
        id
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    let mut history: BTreeMap<String, Vec<Point>> = BTreeMap::new();
    let mut counts: HashMap<String, (i64, bool)> = HashMap::new();
    for r in rows {
        let count = counts.entry(r.key.clone()).or_default();
        count.0 += 1;
        count.1 |= r.imported != 0;
        history.entry(r.key).or_default().push(Point {
            ts: r.ts,
            raw: r.raw,
            value: r.value,
            worst: r.worst,
            thresh: r.thresh,
            when_failed: r.when_failed,
            raw_string: r.raw_string,
        });
    }
    if let Some(hours) = history.get_mut("ata.9") {
        health::unwrap_hours(hours);
    }
    Ok((history, counts))
}

async fn acknowledgements(app: &App, id: i64) -> Result<Vec<Acknowledgement>, RpcError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", ts, note FROM acknowledgements WHERE device_id = ? ORDER BY ts DESC"#,
        id
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|r| Acknowledgement {
            id: r.id,
            ts: r.ts,
            note: r.note,
        })
        .collect())
}

async fn tests(app: &App, id: i64, limit: i64) -> Result<Vec<SelfTest>, RpcError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", kind, origin, started_at, finished_at, status, message, remaining, lifetime_hours,
                  failing_lba, first_lba, last_lba
           FROM self_tests WHERE device_id = ? ORDER BY started_at DESC, id DESC LIMIT ?"#,
        id,
        limit
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|r| SelfTest {
            id: r.id,
            approximate: r.origin == "drive" && r.status != "running",
            kind: r.kind,
            origin: r.origin,
            started_at: r.started_at,
            finished_at: r.finished_at,
            status: r.status,
            message: r.message,
            remaining: r.remaining,
            lifetime_hours: r.lifetime_hours,
            failing_lba: r.failing_lba,
            first_lba: r.first_lba,
            last_lba: r.last_lba,
        })
        .collect())
}

/// The names disks report for attributes spindle has no metadata of, and the disk's overall verdict, from its
/// latest report.
fn from_report(report: Option<&str>) -> (BTreeMap<String, String>, Option<bool>) {
    let Some(report) = report.and_then(|r| crate::smart::parse(r).ok()) else {
        return (BTreeMap::new(), None);
    };
    let names = report
        .readings
        .into_iter()
        .filter_map(|r| Some((r.key, r.name?)))
        .collect();
    (names, report.passed)
}

struct Built {
    summary: DeviceSummary,
    history: BTreeMap<String, Vec<Point>>,
    counts: HashMap<String, (i64, bool)>,
    names: BTreeMap<String, String>,
    acknowledged: Option<i64>,
    report: Option<String>,
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the data, step by step"
)]
async fn build_device(
    app: &App,
    row: DeviceRow,
    filesystems: &[FilesystemSummary],
) -> Result<Built, RpcError> {
    let ts = now();
    let (history, counts) = points(app, row.id).await?;
    let acks = acknowledgements(app, row.id).await?;
    let report = sqlx::query_scalar!("SELECT last_report FROM devices WHERE id = ?", row.id)
        .fetch_one(&app.pool)
        .await
        .map_err(internal)?;
    let (names, passed) = from_report(report.as_deref());
    let last_test = sqlx::query!(
        r#"SELECT kind, finished_at AS "finished_at!", status, message FROM self_tests
           WHERE device_id = ? AND status IN ('passed', 'failed', 'aborted') AND finished_at IS NOT NULL
           ORDER BY finished_at DESC, id DESC LIMIT 1"#,
        row.id
    )
    .fetch_optional(&app.pool)
    .await
    .map_err(internal)?
    .map(|r| TestResult {
        passed: r.status == "passed",
        aborted: r.status == "aborted",
        kind: r.kind,
        finished_at: r.finished_at,
        message: r.message,
    });
    let running = tests(app, row.id, 1)
        .await?
        .into_iter()
        .find(|t| t.status == "running");
    let last_observation = sqlx::query!(
        "SELECT ts, state FROM observations WHERE device_id = ? ORDER BY ts DESC LIMIT 1",
        row.id
    )
    .fetch_optional(&app.pool)
    .await
    .map_err(internal)?;

    let disk = app
        .runtime()
        .disks
        .values()
        .find(|d| d.id == Some(row.id))
        .cloned();
    let (state, read_error, last_read) = match &disk {
        Some(d) => (d.state.clone(), d.error.clone(), d.last_read),
        None => (
            "missing".to_owned(),
            None,
            last_observation.as_ref().map(|o| o.ts),
        ),
    };
    let acknowledged = acks.first().map(|a| a.ts);
    let mut input = Input {
        now: ts,
        recent: i64::try_from(app.config.health.recent.as_secs()).unwrap_or(i64::MAX),
        passed,
        history: history.clone(),
        names: names.clone(),
        acknowledged,
        last_test,
        rotational: row.rotation.unwrap_or_default() > 0,
        read_error: read_error.as_deref(),
        missing_since: disk.is_none().then_some(row.last_seen),
    };
    let mut findings = health::evaluate(&input);
    // Acknowledging changes something only if a finding goes quiet or becomes milder with it.
    input.acknowledged = Some(ts);
    let mut acknowledgeable = health::evaluate(&input) != findings;
    // Scrub errors on this disk, from its filesystems' latest scrubs.
    for fs in filesystems {
        let Some(scrub) = &fs.checked else { continue };
        for member in fs.members.iter().filter(|m| m.device_id == Some(row.id)) {
            let Some(errors) = scrub.per_device.get(&member.devid.to_string()) else {
                continue;
            };
            if errors.total() > 0 && acknowledged.is_none_or(|a| a < scrub.started_at) {
                acknowledgeable = true;
                findings.push(Finding {
                    level: if errors.uncorrectable_errors > 0 {
                        Level::Failing
                    } else {
                        Level::Warning
                    },
                    key: None,
                    title: format!(
                        "The last scrub of {} found {} errors on this disk",
                        fs.label,
                        errors.total()
                    ),
                    detail: format!(
                        "{} checksum, {} read, {} verify errors; {} corrected, {} uncorrectable.",
                        errors.csum_errors,
                        errors.read_errors,
                        errors.verify_errors,
                        errors.corrected_errors,
                        errors.uncorrectable_errors
                    ),
                    since: Some(scrub.started_at),
                });
            }
        }
    }
    findings.sort_by_key(|f| std::cmp::Reverse(f.level));
    let latest = |key: &str| history.get(key).and_then(|p| p.last()).and_then(|p| p.raw);
    let summary = DeviceSummary {
        id: row.id,
        ident: row.ident,
        name: row.name,
        model: row.model,
        family: row.family,
        serial: row.serial,
        protocol: row.protocol,
        capacity: row.capacity,
        rotation: row.rotation,
        first_seen: row.first_seen,
        last_seen: row.last_seen,
        last_read,
        state,
        temperature: latest("temp"),
        power_on_hours: power_on_hours(latest("power_on_hours"), latest("ata.9")),
        level: health::level(&findings),
        findings,
        filesystems: filesystems
            .iter()
            .flat_map(|fs| {
                fs.members
                    .iter()
                    .filter(|m| m.device_id == Some(row.id))
                    .map(|m| FilesystemRef {
                        id: fs.id,
                        label: fs.label.clone(),
                        devid: m.devid,
                    })
            })
            .collect(),
        test: running,
        acknowledged: acks.into_iter().next(),
        acknowledgeable,
    };
    Ok(Built {
        summary,
        history,
        counts,
        names,
        acknowledged,
        report,
    })
}

fn scrub_of(r: ScrubRow) -> Scrub {
    Scrub {
        id: r.id,
        origin: r.origin,
        started_at: r.started_at,
        finished_at: r.finished_at,
        status: r.status,
        paused_by: r.paused_by,
        bytes_total: r.bytes_total,
        bytes_done: r.bytes_done,
        errors: ScrubErrors {
            read_errors: r.read_errors,
            csum_errors: r.csum_errors,
            verify_errors: r.verify_errors,
            super_errors: r.super_errors,
            uncorrectable_errors: r.uncorrectable_errors,
            corrected_errors: r.corrected_errors,
        },
        per_device: serde_json::from_str(&r.per_device).unwrap_or_default(),
        message: r.message,
    }
}

struct ScrubRow {
    id: i64,
    origin: String,
    started_at: i64,
    finished_at: Option<i64>,
    status: String,
    paused_by: Option<String>,
    bytes_total: i64,
    bytes_done: i64,
    read_errors: i64,
    csum_errors: i64,
    verify_errors: i64,
    super_errors: i64,
    uncorrectable_errors: i64,
    corrected_errors: i64,
    per_device: String,
    message: String,
}

async fn scrubs(app: &App, fs_id: i64, limit: i64) -> Result<Vec<Scrub>, RpcError> {
    let rows = sqlx::query_as!(
        ScrubRow,
        r#"SELECT id AS "id!", origin, started_at, finished_at, status, paused_by, bytes_total, bytes_done, read_errors,
                  csum_errors, verify_errors, super_errors, uncorrectable_errors, corrected_errors, per_device, message
           FROM scrubs WHERE filesystem_id = ? ORDER BY started_at DESC, id DESC LIMIT ?"#,
        fs_id,
        limit
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    Ok(rows.into_iter().map(scrub_of).collect())
}

/// A filesystem's latest scrub of a kind (see [`Which`]).
async fn scrub_of_kind(app: &App, fs_id: i64, which: Which) -> Result<Option<Scrub>, RpcError> {
    let Some((id, _)) = latest_scrub(&app.pool, fs_id, which)
        .await
        .map_err(internal)?
    else {
        return Ok(None);
    };
    let row = sqlx::query_as!(
        ScrubRow,
        r#"SELECT id AS "id!", origin, started_at, finished_at, status, paused_by, bytes_total, bytes_done, read_errors,
                  csum_errors, verify_errors, super_errors, uncorrectable_errors, corrected_errors, per_device, message
           FROM scrubs WHERE id = ?"#,
        id
    )
    .fetch_optional(&app.pool)
    .await
    .map_err(internal)?;
    Ok(row.map(scrub_of))
}

#[derive(serde::Deserialize)]
struct StoredMember {
    devid: i64,
    name: String,
    device_id: Option<i64>,
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the data, step by step"
)]
async fn filesystem_summaries(
    app: &App,
    id: Option<i64>,
) -> Result<Vec<FilesystemSummary>, RpcError> {
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", fsid, label, mountpoint, members, last_seen FROM filesystems
           WHERE ?1 IS NULL OR id = ?1 ORDER BY label, fsid"#,
        id
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    let present: HashMap<i64, i64> = app
        .runtime()
        .filesystems
        .iter()
        .map(|(id, fs)| (*id, fs.used))
        .collect();
    let ts = now();
    let recent = i64::try_from(app.config.health.recent.as_secs()).unwrap_or(i64::MAX);
    let mut out = Vec::new();
    for r in rows {
        let members: Vec<StoredMember> = serde_json::from_str(&r.members).unwrap_or_default();
        let scrub = scrubs(app, r.id, 1).await?.into_iter().next();
        let completed = scrub_of_kind(app, r.id, Which::Completed).await?;
        let checked = scrub_of_kind(app, r.id, Which::Checked).await?;
        let mut findings = Vec::new();
        let used = present.get(&r.id).copied();
        if used.is_none() {
            findings.push(Finding {
                level: Level::Notice,
                key: None,
                title: "Not present".to_owned(),
                detail: "The kernel doesn't know this filesystem now.".to_owned(),
                since: Some(r.last_seen),
            });
        } else if r.mountpoint.is_empty() {
            findings.push(Finding {
                level: Level::Notice,
                key: None,
                title: "Not mounted".to_owned(),
                detail: "Scrubs need the filesystem mounted.".to_owned(),
                since: None,
            });
        }
        if let Some(scrub) = &checked {
            let e = &scrub.errors;
            if e.uncorrectable_errors > 0 {
                findings.push(Finding {
                    level: Level::Failing,
                    key: None,
                    title: format!(
                        "The last scrub found {} errors it couldn't repair",
                        e.uncorrectable_errors
                    ),
                    detail: "Some data is damaged in every copy. The kernel log names the files."
                        .to_owned(),
                    since: Some(scrub.started_at),
                });
            } else if e.total() > 0 {
                let fresh = scrub.finished_at.unwrap_or(ts) > ts - recent;
                findings.push(Finding {
                    level: if fresh { Level::Warning } else { Level::Notice },
                    key: None,
                    title: format!("The last scrub found and repaired {} errors", e.total()),
                    detail: format!(
                        "{} checksum, {} read, {} verify errors, repaired from another copy.",
                        e.csum_errors, e.read_errors, e.verify_errors
                    ),
                    since: Some(scrub.started_at),
                });
            }
        }
        if let Some(scrub) = scrub.as_ref().filter(|s| s.status == "failed") {
            findings.push(Finding {
                level: Level::Warning,
                key: None,
                title: "The last scrub failed".to_owned(),
                detail: scrub.message.clone(),
                since: Some(scrub.started_at),
            });
        }
        if let (Some(every), Some(_)) = (app.config.filesystem(&r.label, &r.fsid).every, used) {
            let every = i64::try_from(every.as_secs()).unwrap_or(i64::MAX);
            let last = completed.as_ref().map(|s| s.started_at);
            if last.is_none_or(|l| ts - l > 2 * every) {
                findings.push(Finding {
                    level: Level::Notice,
                    key: None,
                    title: match last {
                        Some(l) => format!("Not scrubbed for {} days", (ts - l) / 86400),
                        None => "Never scrubbed".to_owned(),
                    },
                    detail: "A scrub reads everything and checks it against its checksums."
                        .to_owned(),
                    since: last,
                });
            }
        }
        findings.sort_by_key(|f| std::cmp::Reverse(f.level));
        out.push(FilesystemSummary {
            id: r.id,
            fsid: r.fsid,
            label: r.label,
            mountpoint: r.mountpoint,
            members: members
                .into_iter()
                .map(|m| Member {
                    devid: m.devid,
                    name: m.name,
                    device_id: m.device_id,
                })
                .collect(),
            used: used.unwrap_or_default(),
            present: used.is_some(),
            level: health::level(&findings),
            findings,
            scrub,
            completed,
            checked,
        });
    }
    Ok(out)
}

/// Every disk with its own findings and status, without its filesystems' scrubs (which are notified as scrubs).
pub async fn disk_health(app: &App) -> Result<Vec<DeviceSummary>, RpcError> {
    let mut devices = Vec::new();
    for row in device_rows(app, None).await? {
        devices.push(build_device(app, row, &[]).await?.summary);
    }
    Ok(devices)
}

pub async fn overview(app: &Arc<App>) -> Result<Overview, RpcError> {
    let filesystems = filesystem_summaries(app, None).await?;
    let mut devices = Vec::new();
    for row in device_rows(app, None).await? {
        devices.push(build_device(app, row, &filesystems).await?.summary);
    }
    Ok(Overview {
        version: crate::VERSION.to_owned(),
        now: now(),
        devices,
        filesystems,
        schedule: app.plan().await.map_err(internal)?,
        settings: settings(app),
        agent: app.agent.status(),
        jobs: app.jobs().await.map_err(internal)?,
    })
}

async fn device(app: &Arc<App>, id: i64) -> Result<DeviceDetail, RpcError> {
    let row = device_rows(app, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| error(ErrorCode::NotFound, "no such disk"))?;
    let filesystems = filesystem_summaries(app, None).await?;
    let built = build_device(app, row, &filesystems).await?;
    let report = built
        .report
        .as_deref()
        .and_then(|r| crate::smart::parse(r).ok());
    let mut attributes = Vec::new();
    for (key, points) in &built.history {
        let Some(latest) = points.last() else {
            continue;
        };
        let meta = metadata::lookup(key, built.names.get(key).map(String::as_str));
        let change = health::change(key, points, built.acknowledged);
        let current = latest.comparable(key);
        let changed_at = points
            .windows(2)
            .rev()
            .find(|w| matches!(w, [a, b] if a.comparable(key) != b.comparable(key) || a.value != b.value))
            .and_then(|w| w.last())
            .map(|p| p.ts);
        let shown = match meta.display {
            metadata::Display::Normalized => latest.value,
            metadata::Display::Raw => current,
        };
        let stored = sqlx::query!(
            "SELECT worst, thresh FROM points WHERE device_id = ? AND key = ? ORDER BY ts DESC LIMIT 1",
            id,
            key
        )
        .fetch_optional(&app.pool)
        .await
        .map_err(internal)?;
        attributes.push(Attribute {
            key: key.clone(),
            name: meta.name.clone(),
            description: meta.description.clone(),
            kind: meta.kind,
            ideal: meta.ideal,
            critical: meta.critical,
            display: meta.display,
            unit: meta.unit.clone(),
            value: latest.value,
            worst: stored.as_ref().and_then(|s| s.worst),
            thresh: stored.as_ref().and_then(|s| s.thresh),
            raw: latest.raw,
            raw_string: latest.raw_string.clone(),
            current,
            when_failed: latest.when_failed.clone(),
            baseline: change.map(|c| c.baseline),
            changed_at,
            rose_at: change.and_then(|c| c.last_rise),
            changes: built.counts.get(key).map_or_default(|c| c.0),
            failure_rate: shown.and_then(|v| meta.failure_rate(v)),
            thresholds: meta.thresholds.clone(),
            also: Vec::new(),
            folded: Vec::new(),
        });
    }
    arrange(&mut attributes);
    let schedule = app
        .plan()
        .await
        .map_err(internal)?
        .into_iter()
        .filter(|p| p.device_id == Some(id))
        .collect();
    let backblaze = backblaze(&built.summary, &built.history);
    Ok(DeviceDetail {
        firmware: report.as_ref().map_or_default(|r| r.firmware.clone()),
        short_minutes: report.as_ref().and_then(|r| r.self_test.short_minutes),
        long_minutes: report.as_ref().and_then(|r| r.self_test.long_minutes),
        conveyance_minutes: report.as_ref().and_then(|r| r.self_test.conveyance_minutes),
        selective: report.as_ref().is_some_and(|r| r.self_test.selective),
        conveyance: report.as_ref().is_some_and(|r| r.self_test.conveyance),
        device: built.summary,
        attributes,
        tests: tests(app, id, 100).await?,
        acknowledgements: acknowledgements(app, id).await?,
        schedule,
        backblaze,
    })
}

/// Folds the attributes that read the same thing (see [`fold`]), then puts health first (tracked kinds), the rest
/// by key.
fn arrange(attributes: &mut Vec<Attribute>) {
    fold(attributes);
    let rank = |k: Kind| match k {
        Kind::Media => 0,
        Kind::Link => 1,
        Kind::Mechanical => 2,
        Kind::Wear => 3,
        Kind::Temperature => 4,
        Kind::Info => 5,
    };
    attributes.sort_by(|a, b| {
        rank(a.kind)
            .cmp(&rank(b.kind))
            .then_with(|| natural(&a.key).cmp(&natural(&b.key)))
    });
}

/// A disk's power-on hours: smartctl's, unless attribute 9 says the same counter wrapped (see
/// [`health::unwrap_hours`]).
fn power_on_hours(smartctl: Option<i64>, nine: Option<i64>) -> Option<i64> {
    match (smartctl, nine) {
        (Some(h), Some(n)) if n > h && (n - h) % health::HOURS_WRAP == 0 => Some(n),
        (h, _) => h,
    }
}

/// Keys that read the same thing, the one shown first: the others fold into it, keeping their ratings.
const SAME: &[&[&str]] = &[
    &["ata.194", "ata.190", "nvme.temperature", "temp"],
    &["ata.9", "nvme.power_on_hours", "power_on_hours"],
    &["ata.12", "nvme.power_cycles", "power_cycles"],
];

/// One entry for each thing read: the attributes of [`SAME`] folded into the first one the disk has. The disk's
/// ratings of the folded ones stay on it; smartctl's own readings (no rating) go.
fn fold(attributes: &mut Vec<Attribute>) {
    for group in SAME {
        let Some(key) = group
            .iter()
            .find(|k| attributes.iter().any(|a| a.key == **k))
            .copied()
        else {
            continue;
        };
        let mut folded = Vec::new();
        attributes.retain(|a| {
            let fold = a.key != key && group.contains(&a.key.as_str());
            if fold {
                folded.push(a.clone());
            }
            !fold
        });
        if let Some(kept) = attributes.iter_mut().find(|a| a.key == key) {
            kept.also.extend(
                folded
                    .into_iter()
                    .filter(|a| a.value.is_some())
                    .map(|a| Rating {
                        key: a.key,
                        name: a.name,
                        value: a.value,
                        worst: a.worst,
                        thresh: a.thresh,
                        when_failed: a.when_failed,
                    }),
            );
            kept.folded
                .extend(group.iter().filter(|k| **k != key).map(|k| (*k).to_owned()));
        }
    }
}

/// Backblaze's figures for a disk, from its latest values and the history of its power-on hours.
fn backblaze(
    device: &DeviceSummary,
    history: &BTreeMap<String, Vec<Point>>,
) -> Option<crate::api::Backblaze> {
    let mut attributes = BTreeMap::new();
    let mut hours = Vec::new();
    for (key, points) in history {
        let Some(id) = key
            .strip_prefix("ata.")
            .and_then(|id| id.parse::<u8>().ok())
        else {
            continue;
        };
        if let Some(latest) = points.last() {
            attributes.insert(id, (latest.raw, latest.value));
        }
        if id == 9 || id == 240 {
            hours.extend(points.iter().filter_map(|p| Some((p.ts, id, p.raw?))));
        }
    }
    drive_stats::assess(
        &drive_stats::DATA,
        &drive_stats::Disk {
            protocol: &device.protocol,
            model: &device.model,
            capacity: device.capacity,
            rotation: device.rotation,
            attributes,
            hours,
        },
    )
}

/// `ata.5` before `ata.10`.
fn natural(key: &str) -> (String, i64, String) {
    let (prefix, rest) = key.split_once('.').unwrap_or((key, ""));
    match rest.parse::<i64>() {
        Ok(n) => (prefix.to_owned(), n, String::new()),
        Err(_) => (prefix.to_owned(), i64::MAX, rest.to_owned()),
    }
}

async fn history(
    app: &App,
    id: i64,
    keys: &[String],
    from: Option<i64>,
) -> Result<Vec<Series>, RpcError> {
    let until = sqlx::query_scalar!(
        "SELECT MAX(ts) FROM observations WHERE device_id = ? AND state = 'ok'",
        id
    )
    .fetch_one(&app.pool)
    .await
    .map_err(internal)?;
    let acks: Vec<i64> = acknowledgements(app, id)
        .await?
        .into_iter()
        .map(|a| a.ts)
        .collect();
    let from = from.unwrap_or(i64::MIN);
    let mut out = Vec::new();
    for key in keys.iter().take(20) {
        let rows = sqlx::query!(
            r#"SELECT ts AS "ts!", raw, value, worst, raw_string, imported FROM points
               WHERE device_id = ?1 AND key = ?2
                 AND ts >= COALESCE((SELECT MAX(ts) FROM points WHERE device_id = ?1 AND key = ?2 AND ts <= ?3), ?3)
               ORDER BY ts"#,
            id,
            key,
            from
        )
        .fetch_all(&app.pool)
        .await
        .map_err(internal)?;
        let imported = rows
            .iter()
            .filter(|r| r.imported != 0)
            .map(|r| r.ts)
            .collect();
        let mut stored: Vec<Point> = rows
            .into_iter()
            .map(|r| Point {
                ts: r.ts,
                raw: r.raw,
                value: r.value,
                worst: r.worst,
                thresh: None,
                when_failed: None,
                raw_string: r.raw_string,
            })
            .collect();
        if key == "ata.9" {
            health::unwrap_hours(&mut stored);
        }
        let points = stored
            .iter()
            .map(|p| (p.ts, p.comparable(key), p.value))
            .collect();
        out.push(Series {
            key: key.clone(),
            points,
            imported,
            until,
            acknowledgements: acks.clone(),
        });
    }
    Ok(out)
}

async fn filesystem(app: &Arc<App>, id: i64) -> Result<FilesystemDetail, RpcError> {
    let filesystem = filesystem_summaries(app, Some(id))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| error(ErrorCode::NotFound, "no such filesystem"))?;
    let schedule = app
        .plan()
        .await
        .map_err(internal)?
        .into_iter()
        .filter(|p| p.filesystem_id == Some(id))
        .collect();
    Ok(FilesystemDetail {
        filesystem,
        scrubs: scrubs(app, id, 200).await?,
        schedule,
    })
}

async fn events(app: &App, p: &EventsParams) -> Result<EventsPage, RpcError> {
    let limit = p.limit.unwrap_or(200).clamp(1, 1000);
    // Before the first page: after every event there is.
    let after = p.cursor.unwrap_or(Cursor {
        ts: i64::MAX,
        id: i64::MAX,
    });
    // `ts <= ?` is a range of the index on the time (which ends with the id): the page is read from where it starts.
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", ts, device_id, filesystem_id, kind, level, message, key, old_value, new_value, imported
           FROM events
           WHERE (?1 IS NULL OR device_id = ?1) AND (?2 IS NULL OR filesystem_id = ?2)
             AND ts <= ?3 AND (ts < ?3 OR id < ?4)
           ORDER BY ts DESC, id DESC LIMIT ?5"#,
        p.device_id,
        p.filesystem_id,
        after.ts,
        after.id,
        limit
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    let events = rows
        .into_iter()
        .map(|r| Event {
            id: r.id,
            ts: r.ts,
            device_id: r.device_id,
            filesystem_id: r.filesystem_id,
            level: match r.level.as_str() {
                "failing" => Level::Failing,
                "warning" => Level::Warning,
                "notice" => Level::Notice,
                _ => Level::Ok,
            },
            kind: r.kind,
            message: r.message,
            key: r.key,
            old_value: r.old_value,
            new_value: r.new_value,
            imported: r.imported != 0,
        })
        .collect::<Vec<_>>();
    // A full page may have more after it; a shorter one is the last.
    let next_cursor = (i64::try_from(events.len()) == Ok(limit))
        .then(|| events.last())
        .flatten()
        .map(|e| Cursor { ts: e.ts, id: e.id });
    Ok(EventsPage {
        events,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::notify_tests::{app, pool};
    use crate::db;

    /// Pages of events follow on from each other, newest first, without one left out or shown twice: also where the
    /// order of the times isn't that of the ids (events imported later from an older history), and where events share
    /// a time, across the end of a page.
    #[tokio::test]
    async fn events_come_a_page_at_a_time_newest_first() {
        let pool = pool("events-pages").await;
        let (app, _messages) = app(&pool);
        for (ts, message) in [
            (500, "a"),
            (100, "b"),
            (400, "c"),
            (400, "d"),
            (200, "e"),
            (300, "f"),
        ] {
            db::event(&pool, ts, None, None, "status", Level::Ok, message)
                .await
                .unwrap();
        }
        let mut cursor = None;
        let mut pages = Vec::new();
        loop {
            let p = EventsParams {
                cursor,
                limit: Some(2),
                ..EventsParams::default()
            };
            let page = events(&app, &p).await.unwrap();
            pages.push(
                page.events
                    .iter()
                    .map(|e| e.message.clone())
                    .collect::<Vec<_>>(),
            );
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        // `d` came after `c` at the same time: it is the newer of the two.
        assert_eq!(
            pages,
            [vec!["a", "d"], vec!["c", "f"], vec!["e", "b"], vec![]]
        );
    }

    /// A disk's events are only its own, a page at a time as well.
    #[tokio::test]
    async fn a_disks_events_are_its_own() {
        fn ts(page: &EventsPage) -> Vec<(i64, &str)> {
            page.events
                .iter()
                .map(|e| (e.ts, e.message.as_str()))
                .collect()
        }
        let pool = pool("events-of-a-disk").await;
        let (app, _messages) = app(&pool);
        sqlx::query!("INSERT INTO devices (id, ident, protocol, first_seen, last_seen) VALUES (1, 'x', 'ata', 0, 0)")
            .execute(&pool)
            .await
            .unwrap();
        let disk = 1;
        for ts in 1..=5 {
            db::event(
                &pool,
                ts,
                Some(disk),
                None,
                "status",
                Level::Ok,
                "on the disk",
            )
            .await
            .unwrap();
            db::event(&pool, ts, None, None, "status", Level::Ok, "elsewhere")
                .await
                .unwrap();
        }
        let p = EventsParams {
            device_id: Some(disk),
            limit: Some(3),
            ..EventsParams::default()
        };
        let first = events(&app, &p).await.unwrap();
        let p = EventsParams {
            cursor: first.next_cursor,
            ..p
        };
        let second = events(&app, &p).await.unwrap();
        assert_eq!(
            ts(&first),
            [(5, "on the disk"), (4, "on the disk"), (3, "on the disk")]
        );
        assert_eq!(ts(&second), [(2, "on the disk"), (1, "on the disk")]);
        assert_eq!(second.next_cursor, None);
    }

    #[test]
    fn a_cursor_reads_back_as_written_and_nothing_else_reads_as_one() {
        let cursor = Cursor {
            ts: 1_700_000_000,
            id: 42,
        };
        assert_eq!(cursor.to_string(), "1700000000-42");
        assert_eq!("1700000000-42".parse(), Ok(cursor));
        for bad in [
            "",
            "1",
            "1-",
            "-1",
            "1--2",
            "a-1",
            "1-b",
            "+1-2",
            "1-2-3",
            "99999999999999999999-1",
        ] {
            assert_eq!(bad.parse::<Cursor>(), Err(()), "{bad}");
        }
    }
}

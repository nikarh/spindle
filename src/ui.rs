//! What the UI's methods do (see [`crate::api`] for the protocol).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use crate::api::{
    Acknowledgement, Attribute, Call, DeviceDetail, DeviceSummary, ErrorCode, Event, EventsParams,
    FilesystemDetail, FilesystemRef, FilesystemSummary, Member, Overview, Planned, RpcError, Scrub,
    ScrubErrors, SelfTest, Series, Settings,
};
use crate::app::{App, next_in};
use crate::db::now;
use crate::health::{self, Finding, Input, Level, Point, TestResult};
use crate::metadata::{self, Kind};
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
            let kind = TestKind::parse(&p.kind)
                .ok_or_else(|| error(ErrorCode::BadRequest, "kind: short or long"))?;
            app.start_test(p.id, kind, "manual")
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
            Ok(Value::Null)
        }
        Call::DeviceTestAbort(p) => {
            app.abort_test(p.id)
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
        Call::ScrubCancel(p) => {
            app.cancel_scrub(p.id)
                .await
                .map_err(|e| error(ErrorCode::Conflict, e))?;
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
        short_every: c.self_tests.short.map(secs),
        long_every: c.self_tests.long.map(secs),
        test_hours: c.self_tests.hours.to_string(),
        scrub_every: c.scrub.every.map(secs),
        scrub_hours: c.scrub.hours.to_string(),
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
        r#"SELECT key AS "key!", ts AS "ts!", raw, value, when_failed, raw_string, imported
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
            when_failed: r.when_failed,
            raw_string: r.raw_string,
        });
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
                  failing_lba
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
    let mut findings = health::evaluate(&Input {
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
    });
    // Scrub errors on this disk, from its filesystems' latest scrubs.
    for fs in filesystems {
        let Some(scrub) = &fs.scrub else { continue };
        for member in fs.members.iter().filter(|m| m.device_id == Some(row.id)) {
            let Some(errors) = scrub.per_device.get(&member.devid.to_string()) else {
                continue;
            };
            if errors.total() > 0 && acknowledged.is_none_or(|a| a < scrub.started_at) {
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
        power_on_hours: latest("power_on_hours"),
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
        r#"SELECT id AS "id!", origin, started_at, finished_at, status, bytes_total, bytes_done, read_errors,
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
        if let Some(scrub) = &scrub {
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
            if scrub.status == "failed" {
                findings.push(Finding {
                    level: Level::Warning,
                    key: None,
                    title: "The last scrub failed".to_owned(),
                    detail: scrub.message.clone(),
                    since: Some(scrub.started_at),
                });
            }
        }
        if let (Some(every), Some(_)) = (app.config.scrub.every, used) {
            let every = i64::try_from(every.as_secs()).unwrap_or(i64::MAX);
            let last = scrub.as_ref().map(|s| s.started_at);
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
        });
    }
    Ok(out)
}

pub async fn overview(app: &Arc<App>) -> Result<Overview, RpcError> {
    let filesystems = filesystem_summaries(app, None).await?;
    let mut devices = Vec::new();
    for row in device_rows(app, None).await? {
        devices.push(build_device(app, row, &filesystems).await?.summary);
    }
    Ok(Overview {
        host: app.host.clone(),
        version: crate::VERSION.to_owned(),
        now: now(),
        devices,
        filesystems,
        schedule: plan(app).await?,
        settings: settings(app),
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
        });
    }
    // Health first (tracked kinds), then the rest by key.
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
    let schedule = plan(app)
        .await?
        .into_iter()
        .filter(|p| p.device_id == Some(id))
        .collect();
    Ok(DeviceDetail {
        firmware: report.as_ref().map_or_default(|r| r.firmware.clone()),
        short_minutes: report.as_ref().and_then(|r| r.self_test.short_minutes),
        long_minutes: report.as_ref().and_then(|r| r.self_test.long_minutes),
        device: built.summary,
        attributes,
        tests: tests(app, id, 100).await?,
        acknowledgements: acknowledgements(app, id).await?,
        schedule,
    })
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
            r#"SELECT ts AS "ts!", raw, value, raw_string, imported FROM points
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
        let mut imported = Vec::new();
        let points = rows
            .into_iter()
            .map(|r| {
                if r.imported != 0 {
                    imported.push(r.ts);
                }
                let number = r
                    .raw
                    .map(|raw| metadata::comparable(key, raw, r.raw_string.as_deref()));
                (r.ts, number, r.value)
            })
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
    let schedule = plan(app)
        .await?
        .into_iter()
        .filter(|p| p.filesystem_id == Some(id))
        .collect();
    Ok(FilesystemDetail {
        filesystem,
        scrubs: scrubs(app, id, 200).await?,
        schedule,
    })
}

async fn events(app: &App, p: &EventsParams) -> Result<Vec<Event>, RpcError> {
    let limit = p.limit.unwrap_or(200).clamp(1, 1000);
    let rows = sqlx::query!(
        r#"SELECT id AS "id!", ts, device_id, filesystem_id, kind, level, message, key, old_value, new_value, imported
           FROM events
           WHERE (?1 IS NULL OR device_id = ?1) AND (?2 IS NULL OR filesystem_id = ?2) AND (?3 IS NULL OR id < ?3)
           ORDER BY ts DESC, id DESC LIMIT ?4"#,
        p.device_id,
        p.filesystem_id,
        p.before,
        limit
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    Ok(rows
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
        .collect())
}

/// What the schedule holds: for every present disk its short and long tests, for every present filesystem its
/// scrub, with when each is due and what it waits for.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the data, step by step"
)]
pub async fn plan(app: &Arc<App>) -> Result<Vec<Planned>, RpcError> {
    let ts = now();
    let secs = |d: std::time::Duration| i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
    let (disks, filesystems, scrubbing) = {
        let runtime = app.runtime();
        let disks: Vec<_> = runtime
            .disks
            .iter()
            .map(|(n, d)| (n.clone(), d.clone()))
            .collect();
        let filesystems: Vec<_> = runtime
            .filesystems
            .iter()
            .map(|(id, fs)| (*id, fs.clone()))
            .collect();
        let scrubbing: Vec<i64> = runtime.scrubs.keys().copied().collect();
        (disks, filesystems, scrubbing)
    };
    let external_scrubs: Vec<i64> = sqlx::query_scalar!(
        r#"SELECT filesystem_id AS "id!" FROM scrubs WHERE status = 'running'"#
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    let scrubbing: Vec<i64> = scrubbing.into_iter().chain(external_scrubs).collect();
    // Disks (by kernel name) in a filesystem being scrubbed.
    let busy_disks: Vec<String> = filesystems
        .iter()
        .filter(|(id, _)| scrubbing.contains(id))
        .flat_map(|(_, fs)| fs.members.iter().map(|m| m.disk.clone()))
        .collect();
    let long_running = sqlx::query_scalar!(
        r#"SELECT device_id AS "id!" FROM self_tests WHERE status = 'running' AND kind IN ('long', 'unknown')"#
    )
    .fetch_all(&app.pool)
    .await
    .map_err(internal)?;
    let mut out = Vec::new();

    let tests = &app.config.self_tests;
    for (name, disk) in &disks {
        let Some(id) = disk.id else { continue };
        if !disk.supports_tests {
            continue;
        }
        let model = sqlx::query_scalar!("SELECT model FROM devices WHERE id = ?", id)
            .fetch_optional(&app.pool)
            .await
            .map_err(internal)?
            .unwrap_or_default();
        for (kind, every) in [(TestKind::Short, tests.short), (TestKind::Long, tests.long)] {
            let Some(every) = every else { continue };
            let kind_str = kind.as_str();
            let last = sqlx::query_scalar!(
                "SELECT MAX(started_at) FROM self_tests WHERE device_id = ? AND kind = ?",
                id,
                kind_str
            )
            .fetch_one(&app.pool)
            .await
            .map_err(internal)?;
            let due = last.map_or(ts, |l| l + secs(every));
            let running = disk.testing
                && sqlx::query_scalar!(
                    "SELECT COUNT(*) FROM self_tests WHERE device_id = ? AND kind = ? AND status = 'running'",
                    id,
                    kind_str
                )
                .fetch_one(&app.pool)
                .await
                .map_err(internal)?
                    > 0;
            let waiting = if running {
                None
            } else if disk.testing {
                Some("Another self-test runs on this disk".to_owned())
            } else if disk.state == "error" {
                Some("The disk can't be read".to_owned())
            } else if kind == TestKind::Long && busy_disks.contains(name) {
                Some("A scrub of its filesystem runs".to_owned())
            } else if kind == TestKind::Long && !long_running.is_empty() {
                Some("Another disk runs its long self-test (one at a time)".to_owned())
            } else if app.recently_failed(kind_str, id, ts) {
                Some("It failed to start: retrying later".to_owned())
            } else {
                None
            };
            out.push(Planned {
                task: kind_str.to_owned(),
                device_id: Some(id),
                filesystem_id: None,
                subject: format!("{name} ({model})"),
                last,
                due,
                next: next_in(tests.hours, due.max(ts)),
                running,
                waiting: waiting.filter(|_| due <= ts),
            });
        }
    }

    if let Some(every) = app.config.scrub.every {
        for (id, fs) in &filesystems {
            let last = sqlx::query_scalar!(
                "SELECT MAX(started_at) FROM scrubs WHERE filesystem_id = ?",
                id
            )
            .fetch_one(&app.pool)
            .await
            .map_err(internal)?;
            let due = last.map_or(ts, |l| l + secs(every));
            let running = scrubbing.contains(id);
            let member_disks: Vec<&str> = fs.members.iter().map(|m| m.disk.as_str()).collect();
            let testing_long = disks.iter().any(|(n, d)| {
                member_disks.contains(&n.as_str())
                    && d.id.is_some_and(|i| long_running.contains(&i))
            });
            let waiting = if running {
                None
            } else if fs.mountpoint.is_none() {
                Some("Not mounted".to_owned())
            } else if !scrubbing.is_empty() {
                Some("Another filesystem is being scrubbed (one at a time)".to_owned())
            } else if testing_long {
                Some("A disk of it runs its long self-test".to_owned())
            } else if app.recently_failed("scrub", *id, ts) {
                Some("It failed to start: retrying later".to_owned())
            } else {
                None
            };
            out.push(Planned {
                task: "scrub".to_owned(),
                device_id: None,
                filesystem_id: Some(*id),
                subject: if fs.label.is_empty() {
                    fs.fsid.clone()
                } else {
                    fs.label.clone()
                },
                last,
                due,
                next: next_in(app.config.scrub.hours, due.max(ts)),
                running,
                waiting: waiting.filter(|_| due <= ts),
            });
        }
    }
    out.sort_by_key(|p| (!p.running, p.next));
    Ok(out)
}

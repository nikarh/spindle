//! The schedule: short self-tests, long passes over each disk's surface and btrfs scrubs, each when it is due and
//! only in its hours (local time, `schedule.hours` unless the disk or filesystem has its own).
//!
//! Long jobs, scrubs and long tests, run one at a time on the whole host. A scheduled scrub still running when its
//! hours end is paused, and resumed in its next ones. A long pass that doesn't fit in the hours goes in slices
//! (selective self-tests of consecutive sectors), one a day, each sized to what is left of the hours; a slice still
//! running when they end is stopped, and the next one starts where it got to. What starts from the UI ignores
//! the hours.

use std::sync::Arc;
use std::time::Duration;

use crate::api::{LastRun, Outcome, Planned};
use crate::app::App;
use crate::config::Hours;
use crate::db::{self, now};
use crate::health::Level;
use crate::smart::TestKind;

/// A slice gets this share of what is left of the hours: the disk's own estimate is no promise.
const SLICE_SHARE: f64 = 0.8;
/// A slice isn't started with less than this left of the hours.
const MIN_SLICE: i64 = 15 * 60;
const DAY: i64 = 86_400;
/// What a scrub or long pass paused from the UI waits for: the schedule leaves it until it is resumed there.
const PAUSED_FROM_UI: &str = "Paused from the UI";

pub fn secs(d: Duration) -> i64 {
    i64::try_from(d.as_secs()).unwrap_or(i64::MAX)
}

fn local(ts: i64) -> Option<jiff::ZonedDateTime> {
    jiff::Timestamp::from_second(ts)
        .ok()
        .map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()))
}

/// Whether `ts` is within `hours`, local time.
pub fn in_hours(hours: Hours, ts: i64) -> bool {
    hours.any()
        || local(ts).is_some_and(|z| hours.contains(u8::try_from(z.hour()).unwrap_or_default()))
}

/// How long the hours last, in seconds.
fn length(hours: Hours) -> i64 {
    if hours.any() {
        DAY
    } else {
        (i64::from(hours.end) - i64::from(hours.start)).rem_euclid(24) * 3600
    }
}

/// The first moment after `ts` at `hour`:00 local time.
fn next_at(hour: u8, ts: i64) -> Option<i64> {
    let zoned = local(ts)?;
    let at = zoned
        .date()
        .at(i8::try_from(hour % 24).ok()?, 0, 0, 0)
        .to_zoned_datetime(zoned.time_zone().clone())
        .ok()?;
    let mut at = if hour == 24 {
        at.checked_add(jiff::Span::new().days(1)).ok()?
    } else {
        at
    };
    while at.timestamp().as_second() <= ts {
        at = at.checked_add(jiff::Span::new().days(1)).ok()?;
    }
    Some(at.timestamp().as_second())
}

/// The first moment at or after `ts` within `hours`, local time.
pub fn next_in(hours: Hours, ts: i64) -> i64 {
    if in_hours(hours, ts) {
        ts
    } else {
        next_at(hours.start, ts).unwrap_or(ts)
    }
}

/// When the hours `ts` is in end (`ts` a day on when they never do).
pub fn hours_end(hours: Hours, ts: i64) -> i64 {
    if hours.any() {
        ts + DAY
    } else {
        next_at(hours.end, ts).unwrap_or(ts)
    }
}

/// What the schedule would do for a planned task.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Short(i64),
    Long(i64),
    /// A slice of a long pass: the pass (`None`: a new one), its sectors and the range to read.
    Slice {
        device: i64,
        pass: Option<i64>,
        sectors: i64,
        first: i64,
        last: i64,
    },
    Scrub(i64),
    Resume(i64),
}

impl Action {
    /// The order tasks start in: work under way first.
    fn priority(&self) -> u8 {
        match self {
            Self::Resume(_) => 0,
            Self::Slice { pass: Some(_), .. } => 1,
            Self::Short(_) => 2,
            Self::Scrub(_) => 3,
            Self::Long(_) | Self::Slice { pass: None, .. } => 4,
        }
    }
}

/// A self-test's or long pass's status as an outcome: what isn't running, passed or failed ended early.
fn test_outcome(status: &str) -> Outcome {
    match status {
        "running" => Outcome::Running,
        "passed" => Outcome::Passed,
        "failed" => Outcome::Failed,
        _ => Outcome::Stopped,
    }
}

/// What a self-test said, for its outcome: nothing when it passed, else the disk's words (or its status).
fn test_message(status: &str, message: String, failing_lba: Option<i64>) -> String {
    if status == "passed" || status == "running" {
        return String::new();
    }
    let message = if message.is_empty() {
        status.to_owned()
    } else {
        message
    };
    match failing_lba {
        Some(lba) => format!("{message} (LBA {lba})"),
        None => message,
    }
}

/// The latest run of a task, unless a failed start is more recent.
fn latest(run: Option<LastRun>, failure: Option<(i64, String)>) -> Option<LastRun> {
    match (run, failure) {
        (run, Some((at, message))) if run.as_ref().is_none_or(|r| at >= r.at) => Some(LastRun {
            outcome: Outcome::Failed,
            at,
            finished_at: None,
            started: false,
            message,
        }),
        (run, _) => run,
    }
}

struct Item {
    planned: Planned,
    action: Option<Action>,
}

struct Pass {
    id: i64,
    started_at: i64,
    sectors: i64,
    next_lba: i64,
    paused_by: Option<String>,
}

impl App {
    pub async fn schedule_loop(self: Arc<Self>) {
        // Let the first readings come in first.
        tokio::time::sleep(Duration::from_mins(1)).await;
        loop {
            self.keep_hours().await;
            if let Err(e) = self.run_schedule().await {
                tracing::error!(error = %e, "The schedule failed");
            }
            tokio::time::sleep(Duration::from_mins(1)).await;
        }
    }

    /// Stops scheduled long work whose hours ended: scrubs are paused, slices of long passes stopped.
    async fn keep_hours(self: &Arc<Self>) {
        let ts = now();
        let scrubs: Vec<(i64, String, String)> = {
            let runtime = self.runtime();
            runtime
                .scrubs
                .iter()
                .filter(|(_, w)| w.origin == "schedule" && w.stop.is_none())
                .filter_map(|(id, _)| {
                    let fs = runtime.filesystems.get(id)?;
                    Some((*id, fs.label.clone(), fs.fsid.clone()))
                })
                .collect()
        };
        for (fs_id, label, fsid) in scrubs {
            let hours = self.config.filesystem(&label, &fsid).hours;
            if !in_hours(hours, ts) {
                tracing::info!(%fsid, %hours, "Pausing the scrub: its hours ended");
                if let Err(e) = self.pause_scrub(fs_id, "schedule").await {
                    tracing::warn!(%fsid, error = %e, "Pausing the scrub failed");
                }
            }
        }
        let slices = sqlx::query!(
            r#"SELECT t.device_id, d.ident, d.serial, d.name FROM self_tests t JOIN devices d ON d.id = t.device_id
               WHERE t.status = 'running' AND t.origin = 'schedule' AND t.kind = 'selective'"#
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        for slice in slices {
            let hours = self
                .config
                .disk(&slice.ident, &slice.serial, &slice.name)
                .hours;
            if in_hours(hours, ts) || !self.runtime().stopping.insert(slice.device_id) {
                continue;
            }
            tracing::info!(disk = %slice.name, %hours, "Stopping the segment of the extended self-test: its hours ended");
            if let Err(e) = self.abort_test(slice.device_id).await {
                tracing::warn!(disk = %slice.name, error = %e, "Stopping the self-test failed");
                self.runtime().stopping.remove(&slice.device_id);
            }
        }
    }

    /// Starts one due task, if one may start now.
    async fn run_schedule(self: &Arc<Self>) -> Result<(), String> {
        if !self.agent.reachable() {
            return Ok(());
        }
        let ts = now();
        let mut items = self.schedule().await.map_err(|e| e.to_string())?;
        items.retain(|i| {
            !i.planned.running
                && i.planned.waiting.is_none()
                && i.planned.next <= ts
                && i.action.is_some()
        });
        items.sort_by_key(|i| i.action.as_ref().map(Action::priority));
        let Some(item) = items.into_iter().next() else {
            return Ok(());
        };
        let Some(action) = item.action else {
            return Ok(());
        };
        let (task, id) = (
            item.planned.task.clone(),
            item.planned.device_id.or(item.planned.filesystem_id),
        );
        let result = match action {
            Action::Short(device) => {
                self.start_test(device, TestKind::Short, "schedule", None, None)
                    .await
            }
            Action::Long(device) => {
                self.start_test(device, TestKind::Long, "schedule", None, None)
                    .await
            }
            Action::Slice {
                device,
                pass,
                sectors,
                first,
                last,
            } => self.start_slice(device, pass, sectors, first, last).await,
            Action::Scrub(fs) => self.start_scrub(fs, "schedule").await,
            Action::Resume(fs) => self.resume_scrub(fs, false).await,
        };
        if let Err(e) = result {
            tracing::warn!(task, subject = item.planned.subject, error = %e, "A scheduled task didn't start");
            let id = id.unwrap_or_default();
            self.runtime().failed.insert((task.clone(), id), ts);
            let _ = sqlx::query!(
                "INSERT INTO start_failures (task, device_id, filesystem_id, ts, message) VALUES (?, ?, ?, ?, ?)",
                task,
                item.planned.device_id,
                item.planned.filesystem_id,
                ts,
                e
            )
            .execute(&self.pool)
            .await;
            let message = format!("Scheduled {task} didn't start: {e}");
            let _ = db::event(
                &self.pool,
                ts,
                item.planned.device_id,
                item.planned.filesystem_id,
                "schedule",
                Level::Notice,
                &message,
            )
            .await;
        }
        Ok(())
    }

    async fn start_slice(
        self: &Arc<Self>,
        device: i64,
        pass: Option<i64>,
        sectors: i64,
        first: i64,
        last: i64,
    ) -> Result<(), String> {
        let (pass, created) = if let Some(pass) = pass {
            (pass, false)
        } else {
            let pass = sqlx::query_scalar!(
                r#"INSERT INTO long_passes (device_id, started_at, sectors, status) VALUES (?, ?, ?, 'running')
                   RETURNING id AS "id!""#,
                device,
                now(),
                sectors
            )
            .fetch_one(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
            (pass, true)
        };
        let result = self
            .start_test(
                device,
                TestKind::Selective,
                "schedule",
                Some((first, last)),
                Some(pass),
            )
            .await;
        if result.is_err() && created {
            let _ = sqlx::query!("DELETE FROM long_passes WHERE id = ?", pass)
                .execute(&self.pool)
                .await;
        }
        result
    }

    /// Starts a self-test from the UI: `kind`, or `None` for the long test in segments ([`Self::run_pass`]).
    pub async fn test_now(
        self: &Arc<Self>,
        device: i64,
        kind: Option<TestKind>,
    ) -> Result<(), String> {
        match kind {
            None => self.run_pass(device).await,
            Some(kind) => self.start_test(device, kind, "manual", None, None).await,
        }
    }

    /// Reads the rest of a disk now, from the UI, as one selective self-test that the hours don't stop: the long pass
    /// under way goes on where it got to, or a new one starts from the first sector (`device.test`, `segments`).
    /// Stopped, the pass keeps what it read, and goes on from there.
    pub async fn run_pass(self: &Arc<Self>, device: i64) -> Result<(), String> {
        let pass = sqlx::query!(
            r#"SELECT id AS "id!", sectors, next_lba FROM long_passes
               WHERE device_id = ? AND status = 'running' ORDER BY started_at DESC LIMIT 1"#,
            device
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        if let Some(pass) = pass {
            let (first, last) = rest_of_pass(pass.next_lba, pass.sectors)
                .ok_or("the extended self-test in segments has nothing left to read")?;
            self.start_test(
                device,
                TestKind::Selective,
                "manual",
                Some((first, last)),
                Some(pass.id),
            )
            .await?;
            let _ = sqlx::query!(
                "UPDATE long_passes SET paused_by = NULL WHERE id = ?",
                pass.id
            )
            .execute(&self.pool)
            .await;
            return Ok(());
        }
        let (selective, sectors) = self
            .runtime()
            .disks
            .values()
            .find(|d| d.id == Some(device))
            .map(|d| (d.tests.selective, d.sectors))
            .ok_or("the disk isn't present")?;
        if !selective || sectors <= 0 {
            return Err("this disk can't run selective self-tests".to_owned());
        }
        let pass = sqlx::query_scalar!(
            r#"INSERT INTO long_passes (device_id, started_at, sectors, status) VALUES (?, ?, ?, 'running')
               RETURNING id AS "id!""#,
            device,
            now(),
            sectors
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        let result = self
            .start_test(
                device,
                TestKind::Selective,
                "manual",
                Some((0, sectors - 1)),
                Some(pass),
            )
            .await;
        if result.is_err() {
            let _ = sqlx::query!("DELETE FROM long_passes WHERE id = ?", pass)
                .execute(&self.pool)
                .await;
        }
        result
    }

    /// Asks a scheduled task to run before it is due, or takes that back (`schedule.runEarly`).
    pub async fn run_early(&self, task: &str, id: i64, early: bool) -> Result<(), sqlx::Error> {
        if early {
            let ts = now();
            sqlx::query!(
                "INSERT INTO early_runs (task, subject_id, requested_at) VALUES (?, ?, ?)
                 ON CONFLICT (task, subject_id) DO UPDATE SET requested_at = excluded.requested_at",
                task,
                id,
                ts
            )
            .execute(&self.pool)
            .await?;
        } else {
            sqlx::query!(
                "DELETE FROM early_runs WHERE task = ? AND subject_id = ?",
                task,
                id
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// The latest failed start of a scheduled task.
    async fn start_failure(
        &self,
        task: &str,
        device_id: Option<i64>,
        filesystem_id: Option<i64>,
    ) -> Result<Option<(i64, String)>, sqlx::Error> {
        let row = sqlx::query!(
            "SELECT ts, message FROM start_failures WHERE task = ? AND device_id IS ? AND filesystem_id IS ?
             ORDER BY ts DESC LIMIT 1",
            task,
            device_id,
            filesystem_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| (r.ts, r.message)))
    }

    /// How a disk's latest short self-test went.
    async fn last_short(&self, device_id: i64) -> Result<Option<LastRun>, sqlx::Error> {
        let run = sqlx::query!(
            "SELECT started_at, finished_at, status, message, failing_lba FROM self_tests
             WHERE device_id = ? AND kind = 'short' ORDER BY started_at DESC LIMIT 1",
            device_id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|t| LastRun {
            outcome: test_outcome(&t.status),
            at: t.started_at,
            finished_at: t.finished_at,
            started: true,
            message: test_message(&t.status, t.message, t.failing_lba),
        });
        Ok(latest(
            run,
            self.start_failure("short", Some(device_id), None).await?,
        ))
    }

    /// How a disk's latest extended self-test or long pass went: a pass between slices is paused, a failed one says
    /// what its slice found.
    async fn last_long(
        &self,
        device_id: i64,
        testing: bool,
    ) -> Result<Option<LastRun>, sqlx::Error> {
        let test = sqlx::query!(
            "SELECT started_at, finished_at, status, message, failing_lba FROM self_tests
             WHERE device_id = ? AND kind = 'long' ORDER BY started_at DESC LIMIT 1",
            device_id
        )
        .fetch_optional(&self.pool)
        .await?;
        let pass = sqlx::query!(
            r#"SELECT id AS "id!", started_at, finished_at, status FROM long_passes
               WHERE device_id = ? ORDER BY started_at DESC LIMIT 1"#,
            device_id
        )
        .fetch_optional(&self.pool)
        .await?;
        let test = test.filter(|t| pass.as_ref().is_none_or(|p| t.started_at >= p.started_at));
        let run = match (test, pass) {
            (Some(t), _) => Some(LastRun {
                outcome: test_outcome(&t.status),
                at: t.started_at,
                finished_at: t.finished_at,
                started: true,
                message: test_message(&t.status, t.message, t.failing_lba),
            }),
            (_, Some(p)) => {
                let slice = sqlx::query!(
                    "SELECT status, message, failing_lba FROM self_tests WHERE pass_id = ?
                     ORDER BY started_at DESC LIMIT 1",
                    p.id
                )
                .fetch_optional(&self.pool)
                .await?;
                let outcome = match p.status.as_str() {
                    "running"
                        if testing && slice.as_ref().is_some_and(|s| s.status == "running") =>
                    {
                        Outcome::Running
                    }
                    "running" => Outcome::Paused,
                    status => test_outcome(status),
                };
                let message = match (outcome, slice) {
                    (Outcome::Failed, Some(s)) => test_message("failed", s.message, s.failing_lba),
                    (Outcome::Stopped, _) => "The disk changed or went away".to_owned(),
                    _ => String::new(),
                };
                Some(LastRun {
                    outcome,
                    at: p.started_at,
                    finished_at: p.finished_at,
                    started: true,
                    message,
                })
            }
            (None, None) => None,
        };
        Ok(latest(
            run,
            self.start_failure("long", Some(device_id), None).await?,
        ))
    }

    /// How a filesystem's latest scrub went: errors it couldn't repair make it failed.
    async fn last_scrub(&self, filesystem_id: i64) -> Result<Option<LastRun>, sqlx::Error> {
        let run = sqlx::query!(
            "SELECT started_at, finished_at, status, message, uncorrectable_errors, bytes_done, bytes_total,
                    read_errors + csum_errors + verify_errors + super_errors AS \"errors!: i64\"
             FROM scrubs WHERE filesystem_id = ? ORDER BY started_at DESC LIMIT 1",
            filesystem_id
        )
        .fetch_optional(&self.pool)
        .await?
        .map(|s| {
            let (outcome, message) = match s.status.as_str() {
                "running" => (Outcome::Running, String::new()),
                "paused" => (Outcome::Paused, String::new()),
                "finished" if s.uncorrectable_errors > 0 => (
                    Outcome::Failed,
                    format!(
                        "{} errors, {} not repaired",
                        s.errors, s.uncorrectable_errors
                    ),
                ),
                "finished" if s.errors > 0 => (
                    Outcome::Passed,
                    format!("{} errors, all repaired", s.errors),
                ),
                "finished" => (Outcome::Passed, String::new()),
                status => {
                    // How far one that ended early got.
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_precision_loss,
                        reason = "a percentage"
                    )]
                    let read = (s.bytes_done > 0 && s.bytes_total > 0).then(|| {
                        let pct = (s.bytes_done as f64 * 100.0 / s.bytes_total as f64).min(100.0);
                        format!("{}% read", pct as i64)
                    });
                    let what = if s.message.is_empty() || (status != "failed" && s.message == status) {
                        status.to_owned()
                    } else {
                        s.message
                    };
                    let message = match read {
                        Some(read) => format!("{what}; {read}"),
                        None => what,
                    };
                    let outcome = if status == "failed" {
                        Outcome::Failed
                    } else {
                        Outcome::Stopped
                    };
                    (outcome, message)
                }
            };
            LastRun {
                outcome,
                at: s.started_at,
                finished_at: s.finished_at,
                started: true,
                message,
            }
        });
        Ok(latest(
            run,
            self.start_failure("scrub", None, Some(filesystem_id))
                .await?,
        ))
    }

    /// What the schedule holds, for the UI: every present disk's short tests and long passes, every present
    /// filesystem's scrubs, with when each is due and what it waits for.
    pub async fn plan(&self) -> Result<Vec<Planned>, sqlx::Error> {
        let mut plan: Vec<Planned> = self
            .schedule()
            .await?
            .into_iter()
            .map(|i| i.planned)
            .collect();
        plan.sort_by_key(|p| (!p.running, !p.paused, p.next));
        Ok(plan)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the data, step by step"
    )]
    async fn schedule(&self) -> Result<Vec<Item>, sqlx::Error> {
        let ts = now();
        let (disks, filesystems, ours) = {
            let runtime = self.runtime();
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
            let ours: Vec<i64> = runtime.scrubs.keys().copied().collect();
            (disks, filesystems, ours)
        };
        let others: Vec<i64> = sqlx::query_scalar!(
            r#"SELECT filesystem_id AS "id!" FROM scrubs WHERE status = 'running'"#
        )
        .fetch_all(&self.pool)
        .await?;
        let scrubbing: Vec<i64> = ours.into_iter().chain(others).collect();
        let long_running: Vec<i64> = sqlx::query_scalar!(
            r#"SELECT device_id AS "id!" FROM self_tests
               WHERE status = 'running' AND kind IN ('long', 'selective', 'unknown')"#
        )
        .fetch_all(&self.pool)
        .await?;
        let early: Vec<(String, i64, i64)> =
            sqlx::query!("SELECT task, subject_id, requested_at FROM early_runs")
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| (r.task, r.subject_id, r.requested_at))
                .collect();
        // A request to run early that no start of its task since used up.
        let asked = |task: &str, id: i64, started: Option<i64>| {
            early
                .iter()
                .find(|(t, s, _)| t == task && *s == id)
                .map(|(_, _, at)| *at)
                .filter(|at| started.is_none_or(|s| s < *at))
        };
        let mut out = Vec::new();

        for (name, disk) in &disks {
            let Some(id) = disk.id else { continue };
            if !disk.tests.supported {
                continue;
            }
            let Some(row) =
                sqlx::query!("SELECT ident, serial, model FROM devices WHERE id = ?", id)
                    .fetch_optional(&self.pool)
                    .await?
            else {
                continue;
            };
            let schedule = self.config.disk(&row.ident, &row.serial, name);
            let hours = schedule.hours;
            let subject = format!("{name} ({})", row.model);
            let unreadable = (disk.state == "error").then(|| "The disk can't be read".to_owned());

            if let Some(every) = schedule.short {
                let last = sqlx::query_scalar!(
                    "SELECT MAX(started_at) FROM self_tests WHERE device_id = ? AND kind = 'short'",
                    id
                )
                .fetch_one(&self.pool)
                .await?;
                let early = asked("short", id, last);
                let due = early_due(last.map_or(ts, |l| l + secs(every)), early);
                let running = disk.testing
                    && sqlx::query_scalar!(
                        "SELECT COUNT(*) FROM self_tests WHERE device_id = ? AND kind = 'short' AND status = 'running'",
                        id
                    )
                    .fetch_one(&self.pool)
                    .await?
                        > 0;
                let waiting = if running {
                    None
                } else if disk.testing {
                    Some("Another self-test runs on this disk".to_owned())
                } else if let Some(reason) = unreadable.clone() {
                    Some(reason)
                } else if self.recently_failed("short", id, ts) {
                    Some("It failed to start: retrying later".to_owned())
                } else {
                    None
                };
                out.push(Item {
                    planned: Planned {
                        task: "short".to_owned(),
                        device_id: Some(id),
                        filesystem_id: None,
                        subject: subject.clone(),
                        every: Some(secs(every)),
                        hours: hours.to_string(),
                        last,
                        due,
                        next: next_in(hours, due.max(ts)),
                        running,
                        paused: false,
                        progress: None,
                        note: None,
                        waiting: waiting.filter(|_| due <= ts && in_hours(hours, ts)),
                        last_run: self.last_short(id).await?,
                        early: early.is_some(),
                    },
                    action: Some(Action::Short(id)),
                });
            }

            let Some(every) = schedule.long else { continue };
            let pass = sqlx::query_as!(
                Pass,
                r#"SELECT id AS "id!", started_at, sectors, next_lba, paused_by FROM long_passes
                   WHERE device_id = ? AND status = 'running' ORDER BY started_at DESC LIMIT 1"#,
                id
            )
            .fetch_optional(&self.pool)
            .await?;
            let last = sqlx::query_scalar!(
                r#"SELECT MAX(at) AS "at: i64" FROM (
                       SELECT started_at AS at FROM long_passes WHERE device_id = ?1 AND status IN ('passed', 'failed')
                       UNION ALL
                       SELECT started_at AS at FROM self_tests
                       WHERE device_id = ?1 AND kind = 'long' AND status IN ('passed', 'failed'))"#,
                id
            )
            .fetch_one(&self.pool)
            .await?;
            let started = sqlx::query_scalar!(
                r#"SELECT MAX(at) AS "at: i64" FROM (
                       SELECT started_at AS at FROM long_passes WHERE device_id = ?1
                       UNION ALL
                       SELECT started_at AS at FROM self_tests WHERE device_id = ?1 AND kind IN ('long', 'selective'))"#,
                id
            )
            .fetch_one(&self.pool)
            .await?;
            let early = asked("long", id, started);
            let due = match &pass {
                Some(pass) => pass.started_at,
                None => early_due(last.map_or(ts, |l| l + secs(every)), early),
            };
            let running = long_running.contains(&id);
            let window = length(hours);
            let long_secs = disk.tests.long_minutes.map(|m| m * 60);
            let fits = long_secs.is_none_or(|l| l * 10 <= window * 9);
            let slices = pass.is_some() || (disk.tests.selective && !fits && disk.sectors > 0);
            let left = if in_hours(hours, ts) {
                hours_end(hours, ts) - ts
            } else {
                0
            };
            let note = match long_secs {
                Some(l) if slices => {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_precision_loss,
                        reason = "a rough count of days"
                    )]
                    let days = (l as f64 / (window as f64 * SLICE_SHARE)).ceil() as i64;
                    Some(format!("In segments over about {days} days"))
                }
                Some(_) if !fits => Some(
                    "Takes longer than its hours, and the disk can't test in segments: it runs past them".to_owned(),
                ),
                _ => None,
            };
            let action = if slices {
                long_secs.map(|l| {
                    let (pass_id, sectors, first) =
                        pass.as_ref().map_or((None, disk.sectors, 0), |p| {
                            (Some(p.id), p.sectors, p.next_lba)
                        });
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_precision_loss,
                        reason = "a share of the disk's sectors"
                    )]
                    let count =
                        ((sectors as f64) * (left as f64) * SLICE_SHARE / (l.max(1) as f64)) as i64;
                    Action::Slice {
                        device: id,
                        pass: pass_id,
                        sectors,
                        first,
                        last: (first + count.max(1) - 1).min(sectors - 1),
                    }
                })
            } else {
                Some(Action::Long(id))
            };
            let waiting = if running {
                None
            } else if pass
                .as_ref()
                .is_some_and(|p| p.paused_by.as_deref() == Some("user"))
            {
                Some(PAUSED_FROM_UI.to_owned())
            } else if disk.testing {
                Some("Another self-test runs on this disk".to_owned())
            } else if let Some(reason) = unreadable {
                Some(reason)
            } else if !scrubbing.is_empty() {
                Some("A scrub runs (one long job at a time)".to_owned())
            } else if !long_running.is_empty() {
                Some("Another disk runs its extended self-test (one long job at a time)".to_owned())
            } else if self.recently_failed("long", id, ts) {
                Some("It failed to start: retrying later".to_owned())
            } else if left > 0 && slices && left < MIN_SLICE {
                Some("Too little is left of its hours today".to_owned())
            } else if left > 0 && fits && long_secs.is_some_and(|l| l > left) {
                Some("It doesn't fit in what is left of its hours today".to_owned())
            } else {
                None
            };
            let next = long_next(hours, due, ts, waiting.is_some() && !running);
            // The slice running now has read up to its position: the pass has got that far, not only to where it
            // started.
            let position = if running {
                sqlx::query_scalar!(
                    "SELECT position FROM self_tests
                     WHERE device_id = ? AND status = 'running' AND kind = 'selective' AND position IS NOT NULL",
                    id
                )
                .fetch_optional(&self.pool)
                .await?
                .flatten()
                .unwrap_or(0)
            } else {
                0
            };
            #[allow(clippy::cast_precision_loss, reason = "a percentage")]
            let progress = pass.as_ref().map(|p| {
                (p.next_lba.max(position) as f64 * 100.0 / p.sectors.max(1) as f64)
                    .clamp(0.0, 100.0)
            });
            out.push(Item {
                planned: Planned {
                    task: "long".to_owned(),
                    device_id: Some(id),
                    filesystem_id: None,
                    subject,
                    every: Some(secs(every)),
                    hours: hours.to_string(),
                    last,
                    due,
                    next,
                    running,
                    paused: pass.is_some() && !running,
                    progress,
                    note,
                    waiting: waiting
                        .filter(|w| due <= ts && (in_hours(hours, ts) || w == PAUSED_FROM_UI)),
                    last_run: self.last_long(id, disk.testing).await?,
                    early: early.is_some(),
                },
                action,
            });
        }

        for (id, fs) in &filesystems {
            let schedule = self.config.filesystem(&fs.label, &fs.fsid);
            let paused = self.paused_scrub(*id).await;
            if schedule.every.is_none() && paused.is_none() {
                continue;
            }
            let hours = schedule.hours;
            // Only a scrub that read everything counts as run; after one that ended early (failed, canceled,
            // interrupted) the next waits a while, so as not to start again at once what was just stopped.
            let last = crate::scrub::latest_scrub(&self.pool, *id, crate::scrub::Which::Completed)
                .await?
                .map(|(_, started)| started);
            let latest = sqlx::query!(
                "SELECT started_at, finished_at, status, bytes_done, bytes_total FROM scrubs WHERE filesystem_id = ?
                 ORDER BY started_at DESC LIMIT 1",
                id
            )
            .fetch_optional(&self.pool)
            .await?;
            let running = scrubbing.contains(id);
            let early = asked("scrub", *id, latest.as_ref().map(|l| l.started_at));
            let due = if let (Some(_), Some(latest)) = (&paused, &latest) {
                latest.started_at
            } else {
                let due = last.map_or(ts, |l| l + schedule.every.map_or(0, secs));
                let ended_early = latest
                    .as_ref()
                    .filter(|l| matches!(l.status.as_str(), "failed" | "canceled" | "interrupted"))
                    .and_then(|l| l.finished_at);
                early_due(
                    ended_early.map_or(due, |at| due.max(at + crate::app::RETRY)),
                    early,
                )
            };
            #[allow(clippy::cast_precision_loss, reason = "a percentage")]
            let progress = latest
                .as_ref()
                .filter(|_| running || paused.is_some())
                .map(|l| {
                    (l.bytes_done as f64 * 100.0 / l.bytes_total.max(1) as f64).clamp(0.0, 100.0)
                });
            let waiting = if running {
                None
            } else if paused
                .as_ref()
                .is_some_and(|(_, by, _)| by.as_deref() == Some("user"))
            {
                Some(PAUSED_FROM_UI.to_owned())
            } else if fs.mountpoint.is_none() {
                Some("Not mounted".to_owned())
            } else if !scrubbing.is_empty() {
                Some("Another filesystem is being scrubbed (one long job at a time)".to_owned())
            } else if !long_running.is_empty() {
                Some("A disk runs its extended self-test (one long job at a time)".to_owned())
            } else if self.recently_failed("scrub", *id, ts) {
                Some("It failed to start: retrying later".to_owned())
            } else {
                None
            };
            out.push(Item {
                planned: Planned {
                    task: "scrub".to_owned(),
                    device_id: None,
                    filesystem_id: Some(*id),
                    subject: if fs.label.is_empty() {
                        fs.fsid.clone()
                    } else {
                        fs.label.clone()
                    },
                    every: schedule.every.map(secs),
                    hours: hours.to_string(),
                    last,
                    due,
                    next: next_in(hours, due.max(ts)),
                    running,
                    paused: paused.is_some() && !running,
                    progress,
                    note: None,
                    // Outside its hours they are what it waits for (paused from the UI, it waits for that).
                    waiting: waiting
                        .filter(|w| due <= ts && (in_hours(hours, ts) || w == PAUSED_FROM_UI)),
                    last_run: self.last_scrub(*id).await?,
                    early: early.is_some(),
                },
                action: Some(if paused.is_some() {
                    Action::Resume(*id)
                } else {
                    Action::Scrub(*id)
                }),
            });
        }
        Ok(out)
    }
}

/// When a disk's long test or pass is next: when it is due, in its hours; one due but held back (by other work, or
/// too little left of today's hours) in its next hours after today's. Held back before it is due, it isn't moved.
fn long_next(hours: Hours, due: i64, ts: i64, held: bool) -> i64 {
    if held && due <= ts && in_hours(hours, ts) {
        next_in(hours, hours_end(hours, ts))
    } else {
        next_in(hours, due.max(ts))
    }
}

/// When a task is due, asked to run early (at `asked`) or not.
fn early_due(due: i64, asked: Option<i64>) -> i64 {
    asked.map_or(due, |at| due.min(at))
}

/// The sectors a long pass has left to read, from where it got to to the disk's last sector, if any.
fn rest_of_pass(next_lba: i64, sectors: i64) -> Option<(i64, i64)> {
    (next_lba < sectors).then_some((next_lba.max(0), sectors - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> i64 {
        // Local times of the test's time zone, which is set below.
        s.parse::<jiff::civil::DateTime>()
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .unwrap()
            .timestamp()
            .as_second()
    }

    #[test]
    fn the_rest_of_a_pass() {
        // 1000 sectors, 400 read: 400..=999 left.
        assert_eq!(rest_of_pass(400, 1000), Some((400, 999)));
        assert_eq!(rest_of_pass(0, 1000), Some((0, 999)));
        assert_eq!(rest_of_pass(999, 1000), Some((999, 999)));
        // Everything read (the pass passes when its last slice is recorded): nothing to start.
        assert_eq!(rest_of_pass(1000, 1000), None);
    }

    #[test]
    fn hours() {
        let morning = Hours { start: 8, end: 13 };
        assert!(in_hours(morning, at("2026-12-03T08:00")));
        assert!(in_hours(morning, at("2026-12-03T12:59")));
        assert!(!in_hours(morning, at("2026-12-03T13:00")));
        assert_eq!(
            next_in(morning, at("2026-12-03T07:10")),
            at("2026-12-03T08:00")
        );
        assert_eq!(
            next_in(morning, at("2026-12-03T14:00")),
            at("2026-12-04T08:00")
        );
        assert_eq!(
            next_in(morning, at("2026-12-03T09:00")),
            at("2026-12-03T09:00")
        );
        assert_eq!(
            hours_end(morning, at("2026-12-03T09:30")),
            at("2026-12-03T13:00")
        );
        assert_eq!(length(morning), 5 * 3600);

        let night = Hours { start: 22, end: 4 };
        assert!(in_hours(night, at("2026-12-03T23:00")));
        assert!(in_hours(night, at("2026-12-04T03:00")));
        assert_eq!(
            hours_end(night, at("2026-12-03T23:00")),
            at("2026-12-04T04:00")
        );
        assert_eq!(length(night), 6 * 3600);

        let late = Hours { start: 20, end: 24 };
        assert_eq!(
            hours_end(late, at("2026-12-03T21:00")),
            at("2026-12-04T00:00")
        );
        let any = Hours { start: 0, end: 24 };
        assert!(in_hours(any, at("2026-12-03T03:00")));
        assert_eq!(length(any), DAY);
    }

    #[test]
    fn a_long_test_held_back_is_next_in_its_next_hours_only_when_due() {
        let morning = Hours { start: 8, end: 13 };
        let ts = at("2026-12-05T09:30");
        // Due, but another long job runs: tomorrow's hours.
        assert_eq!(
            long_next(morning, at("2026-12-01T10:00"), ts, true),
            at("2026-12-06T08:00")
        );
        // Not held back: now.
        assert_eq!(long_next(morning, at("2026-12-01T10:00"), ts, false), ts);
        // Run yesterday and due in half a year: a long job running now doesn't make it due tomorrow.
        let due = at("2027-06-02T10:00");
        assert_eq!(long_next(morning, due, ts, true), due);
        assert_eq!(long_next(morning, due, ts, false), due);
        // Due later today and held back now: when it is due.
        assert_eq!(
            long_next(morning, at("2026-12-05T11:00"), ts, true),
            at("2026-12-05T11:00")
        );
    }

    #[test]
    fn work_under_way_goes_first() {
        let mut actions = [
            Action::Long(1),
            Action::Scrub(1),
            Action::Short(1),
            Action::Slice {
                device: 1,
                pass: Some(1),
                sectors: 10,
                first: 0,
                last: 1,
            },
            Action::Resume(2),
        ];
        actions.sort_by_key(Action::priority);
        assert_eq!(actions[0], Action::Resume(2));
        assert!(matches!(actions[1], Action::Slice { .. }));
        assert_eq!(actions[2], Action::Short(1));
        assert_eq!(actions[4], Action::Long(1));
    }

    #[test]
    fn a_failed_start_shows_until_a_run_is_newer() {
        let run = |at| LastRun {
            outcome: Outcome::Passed,
            at,
            finished_at: Some(at + 60),
            started: true,
            message: String::new(),
        };
        let failed = latest(
            Some(run(100)),
            Some((200, "Read-only file system".to_owned())),
        )
        .unwrap();
        assert_eq!(failed.outcome, Outcome::Failed);
        assert!(!failed.started);
        assert_eq!(failed.message, "Read-only file system");
        assert_eq!(
            latest(Some(run(300)), Some((200, String::new()))),
            Some(run(300))
        );
        assert!(latest(None, Some((200, String::new()))).is_some());
        assert_eq!(latest(None, None), None);
        assert_eq!(test_outcome("aborted"), Outcome::Stopped);
        assert_eq!(
            test_message("passed", "Completed without error".to_owned(), None),
            ""
        );
        assert_eq!(
            test_message("failed", "Completed: read failure".to_owned(), Some(42)),
            "Completed: read failure (LBA 42)"
        );
    }
}

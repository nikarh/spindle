//! btrfs scrubs, run by the agent one at a time: started, paused (when their hours end, or from the UI), resumed and
//! canceled here, and followed through the agent's `ScrubStatus` until they are over. Scrubs something else runs are
//! noticed in btrfs-progs' status file.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;

use spindle_varlink::agent::{AgentError, Exit};

use crate::agent::{CallError, Filesystem, ScrubFile};
use crate::api::ScrubErrors;
use crate::app::{App, Watched};
use crate::db::{self, now};
use crate::health::Level;

/// How often a running scrub's progress is read.
const SCRUB_POLL: Duration = Duration::from_secs(15);
/// A status file not written for this long belongs to a scrub that no longer runs.
const STALE: i64 = 180;

/// How a scrub ended, for its row and its event.
struct Outcome {
    status: &'static str,
    paused_by: Option<&'static str>,
    level: Level,
    text: String,
    note: Option<String>,
}

impl App {
    /// After a restart of Spindle: the scrubs it ran are followed again, through the agent that runs them.
    pub async fn recover_scrubs(self: &Arc<Self>) {
        let running = sqlx::query!(
            r#"SELECT s.id AS "id!", s.filesystem_id, s.origin, f.fsid FROM scrubs s
               JOIN filesystems f ON f.id = s.filesystem_id
               WHERE s.status = 'running' AND s.origin != 'external'"#
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        for scrub in running {
            tracing::info!(fsid = %scrub.fsid, "Following the scrub that ran before Spindle restarted");
            self.spawn_watch(
                scrub.filesystem_id,
                scrub.id,
                scrub.fsid,
                scrub.origin,
                None,
            );
        }
    }

    /// The filesystem's fsid and used bytes, if it is present and mounted.
    fn mounted(&self, fs_id: i64) -> Result<(String, i64), String> {
        let runtime = self.runtime();
        let fs = runtime
            .filesystems
            .get(&fs_id)
            .ok_or("the filesystem isn't present")?;
        if fs.mountpoint.is_none() {
            return Err("the filesystem isn't mounted".to_owned());
        }
        Ok((fs.fsid.clone(), fs.used))
    }

    /// Whether a scrub of the filesystem may start (or go on) now: not while it is being scrubbed, nor while a long
    /// job runs on one of its disks (a scrub of another filesystem on it, a long self-test).
    async fn may_scrub(&self, fs_id: i64) -> Result<(), String> {
        if self.runtime().scrubs.contains_key(&fs_id) {
            return Err("this filesystem is being scrubbed".to_owned());
        }
        let disks = self
            .filesystem_disks(fs_id)
            .await
            .map_err(|e| e.to_string())?;
        match self.overlapping(&disks).await {
            Some(busy) => Err(busy),
            None => Ok(()),
        }
    }

    /// The paused scrub of a filesystem: its id and who paused it.
    pub async fn paused_scrub(&self, fs_id: i64) -> Option<(i64, Option<String>, String)> {
        sqlx::query!(
            r#"SELECT id AS "id!", paused_by, origin FROM scrubs WHERE filesystem_id = ? AND status = 'paused'
               ORDER BY started_at DESC LIMIT 1"#,
            fs_id
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .map(|r| (r.id, r.paused_by, r.origin))
    }

    /// Starts a scrub of a filesystem now; a paused one is resumed instead.
    pub async fn start_scrub(self: &Arc<Self>, fs_id: i64, origin: &str) -> Result<(), String> {
        if self.paused_scrub(fs_id).await.is_some() {
            return self.resume_scrub(fs_id, origin != "schedule").await;
        }
        let (fsid, used) = self.mounted(fs_id)?;
        self.may_scrub(fs_id).await?;
        let ts = now();
        // Registered before the agent starts it, so the readings don't take it for one something else runs.
        self.claim(fs_id, origin);
        if let Err(e) = self.agent.start_scrub(&fsid, false).await {
            self.runtime().scrubs.remove(&fs_id);
            let message = e.to_string();
            // btrfs ran and failed at once (the agent refused nothing): a run of its own that failed. btrfs-progs
            // may have written a status file for it, which isn't then taken for a scrub something else ran.
            if !matches!(e, CallError::Refused(AgentError::Failed { .. })) {
                return Err(message);
            }
            let _ = sqlx::query!(
                "INSERT INTO scrubs (filesystem_id, origin, started_at, finished_at, status, bytes_total, message)
                 VALUES (?, ?, ?, ?, 'failed', ?, ?)",
                fs_id,
                origin,
                ts,
                ts,
                used,
                message
            )
            .execute(&self.pool)
            .await;
            self.notify();
            return Err(message);
        }
        let id = sqlx::query_scalar!(
            r#"INSERT INTO scrubs (filesystem_id, origin, started_at, status, bytes_total)
               VALUES (?, ?, ?, 'running', ?) RETURNING id AS "id!""#,
            fs_id,
            origin,
            ts,
            used
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| {
            self.runtime().scrubs.remove(&fs_id);
            e.to_string()
        })?;
        let message = format!("Scrub started ({origin})");
        let _ = db::event(
            &self.pool,
            ts,
            None,
            Some(fs_id),
            "scrub",
            Level::Ok,
            &message,
        )
        .await;
        tracing::info!(%fsid, origin, "Scrub started");
        self.spawn_watch(fs_id, id, fsid, origin.to_owned(), Some(ts));
        self.notify();
        Ok(())
    }

    /// Resumes the paused scrub of a filesystem: by hand (from the UI), or by the schedule or Spindle itself.
    pub async fn resume_scrub(self: &Arc<Self>, fs_id: i64, by_hand: bool) -> Result<(), String> {
        let (scrub_id, _, origin) = self
            .paused_scrub(fs_id)
            .await
            .ok_or("no scrub of this filesystem is paused")?;
        let origin = resumed_origin(&origin, by_hand).to_owned();
        let (fsid, _) = self.mounted(fs_id)?;
        self.may_scrub(fs_id).await?;
        self.claim(fs_id, &origin);
        if let Err(e) = self.agent.start_scrub(&fsid, true).await {
            self.runtime().scrubs.remove(&fs_id);
            // Nothing to resume (btrfs-progs lost its place): the paused scrub is over.
            if let CallError::Refused(refusal) = &e {
                let message = refusal.to_string();
                let _ = sqlx::query!(
                    "UPDATE scrubs SET status = 'interrupted', paused_by = NULL, finished_at = ?, message = ?
                     WHERE id = ?",
                    now(),
                    message,
                    scrub_id
                )
                .execute(&self.pool)
                .await;
                self.notify();
            }
            return Err(e.into());
        }
        let _ = sqlx::query!(
            "UPDATE scrubs SET status = 'running', paused_by = NULL, origin = ? WHERE id = ?",
            origin,
            scrub_id
        )
        .execute(&self.pool)
        .await;
        let _ = db::event(
            &self.pool,
            now(),
            None,
            Some(fs_id),
            "scrub",
            Level::Ok,
            "Scrub resumed",
        )
        .await;
        tracing::info!(%fsid, "Scrub resumed");
        self.spawn_watch(fs_id, scrub_id, fsid, origin, None);
        self.notify();
        Ok(())
    }

    /// Stops the running scrub of a filesystem: paused (`by` is `schedule` or `user`), or for good (`cancel`).
    async fn stop_scrub(self: &Arc<Self>, fs_id: i64, by: &'static str) -> Result<(), String> {
        let fsid = {
            let mut runtime = self.runtime();
            let fsid = runtime
                .filesystems
                .get(&fs_id)
                .map(|f| f.fsid.clone())
                .ok_or("the filesystem isn't present")?;
            let watched = runtime
                .scrubs
                .get_mut(&fs_id)
                .ok_or("no scrub of this filesystem runs")?;
            watched.stop = Some(by);
            fsid
        };
        let result = self.agent.cancel_scrub(&fsid).await;
        if result.is_err()
            && let Some(watched) = self.runtime().scrubs.get_mut(&fs_id)
        {
            watched.stop = None;
        }
        result.map_err(String::from)
    }

    pub async fn pause_scrub(self: &Arc<Self>, fs_id: i64, by: &'static str) -> Result<(), String> {
        self.stop_scrub(fs_id, by).await
    }

    /// Cancels the running or paused scrub of a filesystem, or one something else runs.
    pub async fn cancel_scrub(self: &Arc<Self>, fs_id: i64) -> Result<(), String> {
        if self.runtime().scrubs.contains_key(&fs_id) {
            return self.stop_scrub(fs_id, "cancel").await;
        }
        if let Some((scrub_id, _, _)) = self.paused_scrub(fs_id).await {
            let ts = now();
            let _ = sqlx::query!(
                "UPDATE scrubs SET status = 'canceled', paused_by = NULL, finished_at = ? WHERE id = ?",
                ts,
                scrub_id
            )
            .execute(&self.pool)
            .await;
            let _ = db::event(
                &self.pool,
                ts,
                None,
                Some(fs_id),
                "scrub",
                Level::Notice,
                "Scrub canceled",
            )
            .await;
            self.notify();
            return Ok(());
        }
        let fsid = self
            .runtime()
            .filesystems
            .get(&fs_id)
            .map(|f| f.fsid.clone())
            .ok_or("the filesystem isn't present")?;
        self.agent.cancel_scrub(&fsid).await.map_err(String::from)
    }

    /// Marks a scrub of the filesystem as Spindle's.
    fn claim(&self, fs_id: i64, origin: &str) {
        self.runtime().scrubs.insert(
            fs_id,
            Watched {
                origin: origin.to_owned(),
                stop: None,
            },
        );
    }

    fn spawn_watch(
        self: &Arc<Self>,
        fs_id: i64,
        scrub_id: i64,
        fsid: String,
        origin: String,
        since: Option<i64>,
    ) {
        self.claim(fs_id, &origin);
        let app = Arc::clone(self);
        tokio::spawn(async move {
            let resume = app.watch(fs_id, scrub_id, &fsid, &origin, since).await;
            app.runtime().scrubs.remove(&fs_id);
            app.notify();
            if resume && let Err(e) = app.resume_scrub(fs_id, false).await {
                tracing::warn!(%fsid, error = %e, "Resuming the scrub failed");
            }
        });
    }

    /// Follows a scrub until it is over. Returns whether to resume it at once (a manual scrub that stopped with
    /// the agent).
    async fn watch(
        &self,
        fs_id: i64,
        scrub_id: i64,
        fsid: &str,
        origin: &str,
        since: Option<i64>,
    ) -> bool {
        let mut wait = Duration::from_secs(2);
        loop {
            tokio::time::sleep(wait).await;
            wait = SCRUB_POLL;
            let state = match self.agent.scrub_status(fsid).await {
                Ok(state) => state,
                // The agent no longer knows the filesystem.
                Err(CallError::Refused(e)) => {
                    let outcome = Outcome {
                        status: "interrupted",
                        paused_by: None,
                        level: Level::Warning,
                        text: format!("Scrub interrupted: {e}"),
                        note: Some(e.to_string()),
                    };
                    self.end_scrub(fs_id, scrub_id, None, outcome).await;
                    return false;
                }
                // Until the agent answers again; the UI says it doesn't.
                Err(CallError::Unreachable(_)) => continue,
            };
            // The status file still holds the previous scrub until btrfs-progs writes the new one.
            let file = state
                .file
                .filter(|f| since.is_none_or(|since| f.started() >= since - 5));
            if state.running {
                if let Some(file) = &file {
                    let (errors, per_device) = scrub_errors(file);
                    let _ = update_scrub(
                        &self.pool,
                        scrub_id,
                        "running",
                        None,
                        file.bytes_done(),
                        &errors,
                        &per_device,
                        None,
                    )
                    .await;
                    self.notify();
                }
                continue;
            }
            let stop = self.runtime().scrubs.get(&fs_id).and_then(|w| w.stop);
            let (outcome, resume) = outcome(file.as_ref(), state.exited.as_ref(), stop, origin);
            let errors = file.as_ref().map_or_default(scrub_errors).0;
            tracing::info!(
                fsid,
                status = outcome.status,
                errors = errors.total(),
                "Scrub over"
            );
            self.end_scrub(fs_id, scrub_id, file.as_ref(), outcome)
                .await;
            return resume;
        }
    }

    async fn end_scrub(
        &self,
        fs_id: i64,
        scrub_id: i64,
        file: Option<&ScrubFile>,
        outcome: Outcome,
    ) {
        let ts = now();
        let (errors, per_device) = file.map_or_default(scrub_errors);
        let bytes_done = file.map_or_default(ScrubFile::bytes_done);
        let finished_at = (outcome.status != "paused").then_some(ts);
        let _ = update_scrub(
            &self.pool,
            scrub_id,
            outcome.status,
            finished_at,
            bytes_done,
            &errors,
            &per_device,
            outcome.note.as_deref(),
        )
        .await;
        let _ = sqlx::query!(
            "UPDATE scrubs SET paused_by = ? WHERE id = ?",
            outcome.paused_by,
            scrub_id
        )
        .execute(&self.pool)
        .await;
        let _ = db::event(
            &self.pool,
            ts,
            None,
            Some(fs_id),
            "scrub",
            outcome.level,
            &outcome.text,
        )
        .await;
    }

    /// A scrub something else runs (or ran): btrfs-progs' status file has it.
    pub async fn check_external_scrub(&self, fs_id: i64, fs: &Filesystem) {
        if self.runtime().scrubs.contains_key(&fs_id) {
            return;
        }
        let Ok(state) = self.agent.scrub_status(&fs.fsid).await else {
            return;
        };
        let Some(file) = state.file else { return };
        if let Err(e) = self.note_external_scrub(fs_id, fs, &file).await {
            tracing::error!(fsid = %fs.fsid, error = %e, "Noting a scrub failed");
        }
    }

    async fn note_external_scrub(
        &self,
        fs_id: i64,
        fs: &Filesystem,
        file: &ScrubFile,
    ) -> Result<(), sqlx::Error> {
        let started = file.started();
        if started == 0 {
            return Ok(());
        }
        // A scrub Spindle ran (resumed ones included), or one already noted.
        let known = sqlx::query!(
            r#"SELECT id AS "id!", status FROM scrubs
               WHERE filesystem_id = ?1
                 AND (ABS(started_at - ?2) < 120 OR (started_at <= ?2 AND COALESCE(finished_at, ?2) >= ?2 - 120))
               ORDER BY started_at DESC LIMIT 1"#,
            fs_id,
            started
        )
        .fetch_optional(&self.pool)
        .await?;
        let state = external_status(file, now());
        let finished = (state != "running").then(|| started + file.duration());
        let (errors, per_device) = scrub_errors(file);
        let id = match known {
            // Spindle's, or already noted and over.
            Some(row) if row.status != "running" => return Ok(()),
            Some(row) => row.id,
            None => {
                let used = fs.used;
                sqlx::query_scalar!(
                    r#"INSERT INTO scrubs (filesystem_id, origin, started_at, status, bytes_total)
                       VALUES (?, 'external', ?, 'running', ?) RETURNING id AS "id!""#,
                    fs_id,
                    started,
                    used
                )
                .fetch_one(&self.pool)
                .await?
            }
        };
        update_scrub(
            &self.pool,
            id,
            state,
            finished,
            file.bytes_done(),
            &errors,
            &per_device,
            None,
        )
        .await
    }
}

/// Which of a filesystem's scrubs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// The latest one that read the whole filesystem (`finished`), errors found or not: the filesystem's last
    /// scrub, from which the next one is due. A scrub that failed, was canceled or interrupted doesn't count, however
    /// far it got.
    Completed,
    /// The latest one that read anything (finished, or not without reading): what the errors found are taken from.
    Checked,
}

/// The id and start of a filesystem's latest scrub of a kind.
/// Who a resumed scrub belongs to. One resumed by hand is a manual scrub from then on, whoever started it: the
/// schedule no longer pauses it when its hours end (nor waits for them when the agent restarts), and it runs until
/// it finishes or is paused or canceled from the UI.
fn resumed_origin(origin: &str, by_hand: bool) -> &str {
    if by_hand { "manual" } else { origin }
}

pub async fn latest_scrub(
    pool: &SqlitePool,
    filesystem_id: i64,
    which: Which,
) -> Result<Option<(i64, i64)>, sqlx::Error> {
    let row = match which {
        Which::Completed => sqlx::query!(
            r#"SELECT id AS "id!", started_at FROM scrubs WHERE filesystem_id = ? AND status = 'finished'
               ORDER BY started_at DESC, id DESC LIMIT 1"#,
            filesystem_id
        )
        .fetch_optional(pool)
        .await?
        .map(|r| (r.id, r.started_at)),
        Which::Checked => sqlx::query!(
            r#"SELECT id AS "id!", started_at FROM scrubs
               WHERE filesystem_id = ? AND (status = 'finished' OR bytes_done > 0)
               ORDER BY started_at DESC, id DESC LIMIT 1"#,
            filesystem_id
        )
        .fetch_optional(pool)
        .await?
        .map(|r| (r.id, r.started_at)),
    };
    Ok(row)
}

/// The state of a scrub something else runs, from btrfs-progs' status file alone. btrfs-progs marks a device
/// `finished` whenever its scrub returned, and `canceled` too when it returned an error (a cancel among them).
fn external_status(file: &ScrubFile, now: i64) -> &'static str {
    if file.canceled() {
        "canceled"
    } else if file.finished() {
        "finished"
    } else if now - file.updated < STALE {
        "running"
    } else {
        "interrupted"
    }
}

/// How a scrub that no longer runs ended, from its status file, the exit of `btrfs scrub` and what Spindle asked of
/// it; and whether to resume it at once (a manual scrub that stopped with the agent).
fn outcome(
    file: Option<&ScrubFile>,
    exited: Option<&Exit>,
    stop: Option<&'static str>,
    origin: &str,
) -> (Outcome, bool) {
    let canceled = file.is_some_and(ScrubFile::canceled);
    // btrfs-progs marks a device finished whenever its scrub returned: done only without an error.
    let finished = file.is_some_and(ScrubFile::finished) && !canceled;
    // `btrfs scrub` said why it failed (a cancel isn't a failure: it is told apart below).
    let failure = exited
        .filter(|e| !e.success && !e.message.is_empty())
        .map(|e| e.message.clone())
        .filter(|m| !m.to_lowercase().contains("cancel"));
    let errors = file.map_or_default(scrub_errors).0;
    let mut resume = false;
    let outcome = if finished {
        let level = if errors.uncorrectable_errors > 0 {
            Level::Failing
        } else if errors.total() > 0 {
            Level::Warning
        } else {
            Level::Ok
        };
        Outcome {
            status: "finished",
            paused_by: None,
            level,
            text: if errors.total() == 0 {
                "Scrub finished: no errors".to_owned()
            } else {
                format!(
                    "Scrub finished: {} errors, {} corrected, {} uncorrectable",
                    errors.total(),
                    errors.corrected_errors,
                    errors.uncorrectable_errors
                )
            },
            note: None,
        }
    } else if let Some(by @ ("schedule" | "user")) = stop {
        Outcome {
            status: "paused",
            paused_by: Some(by),
            level: Level::Ok,
            text: if by == "schedule" {
                "Scrub paused at the end of its hours".to_owned()
            } else {
                "Scrub paused".to_owned()
            },
            note: None,
        }
    } else if stop == Some("cancel") {
        Outcome {
            status: "canceled",
            paused_by: None,
            level: Level::Notice,
            text: "Scrub canceled".to_owned(),
            note: None,
        }
    } else if exited.is_none() && file.is_some() {
        // The agent restarted: btrfs-progs canceled the scrub as it stopped. A scheduled scrub goes on in its
        // hours, a manual one at once.
        resume = origin != "schedule";
        Outcome {
            status: "paused",
            paused_by: Some("schedule"),
            level: Level::Notice,
            text: "Scrub stopped with the agent: it will be resumed".to_owned(),
            note: Some("Stopped with the agent".to_owned()),
        }
    } else if let Some(message) = failure {
        Outcome {
            status: "failed",
            paused_by: None,
            level: Level::Warning,
            text: format!("Scrub failed: {message}"),
            note: Some(message),
        }
    } else if canceled {
        Outcome {
            status: "canceled",
            paused_by: None,
            level: Level::Notice,
            text: "Scrub canceled (by something else)".to_owned(),
            note: None,
        }
    } else {
        let message = exited
            .map(|e| e.message.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "btrfs' status file doesn't show it".to_owned());
        Outcome {
            status: "failed",
            paused_by: None,
            level: Level::Warning,
            text: format!("Scrub failed: {message}"),
            note: Some(message),
        }
    };
    (outcome, resume)
}

/// The error counters of a scrub, summed and by devid.
pub fn scrub_errors(file: &ScrubFile) -> (ScrubErrors, BTreeMap<String, ScrubErrors>) {
    let per_device: BTreeMap<String, ScrubErrors> = file
        .devices
        .iter()
        .map(|(devid, d)| {
            (
                devid.clone(),
                ScrubErrors {
                    read_errors: d.read_errors,
                    csum_errors: d.csum_errors,
                    verify_errors: d.verify_errors,
                    super_errors: d.super_errors,
                    uncorrectable_errors: d.uncorrectable_errors,
                    corrected_errors: d.corrected_errors,
                },
            )
        })
        .collect();
    let mut total = ScrubErrors::default();
    for e in per_device.values() {
        total.read_errors += e.read_errors;
        total.csum_errors += e.csum_errors;
        total.verify_errors += e.verify_errors;
        total.super_errors += e.super_errors;
        total.uncorrectable_errors += e.uncorrectable_errors;
        total.corrected_errors += e.corrected_errors;
    }
    (total, per_device)
}

#[allow(clippy::too_many_arguments)]
async fn update_scrub(
    pool: &SqlitePool,
    id: i64,
    status: &str,
    finished_at: Option<i64>,
    bytes_done: i64,
    errors: &ScrubErrors,
    per_device: &BTreeMap<String, ScrubErrors>,
    message: Option<&str>,
) -> Result<(), sqlx::Error> {
    let per_device = serde_json::to_string(per_device).unwrap_or_default();
    sqlx::query!(
        "UPDATE scrubs SET status = ?, finished_at = ?, bytes_done = ?, read_errors = ?, csum_errors = ?,
                verify_errors = ?, super_errors = ?, uncorrectable_errors = ?, corrected_errors = ?,
                per_device = ?, message = COALESCE(?, message)
         WHERE id = ?",
        status,
        finished_at,
        bytes_done,
        errors.read_errors,
        errors.csum_errors,
        errors.verify_errors,
        errors.super_errors,
        errors.uncorrectable_errors,
        errors.corrected_errors,
        per_device,
        message,
        id
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use spindle_varlink::agent::DeviceScrub;

    use super::*;

    fn file(finished: bool, canceled: bool, csum: i64) -> ScrubFile {
        let device = DeviceScrub {
            data_bytes_scrubbed: 100,
            csum_errors: csum,
            corrected_errors: csum,
            started: 1000,
            finished,
            canceled,
            ..DeviceScrub::default()
        };
        ScrubFile {
            devices: [("1".to_owned(), device)].into(),
            updated: 2000,
        }
    }

    fn failed() -> Exit {
        Exit {
            success: false,
            message: "ERROR: scrub is already running".to_owned(),
        }
    }

    #[test]
    fn how_scrubs_end() {
        let done = file(true, false, 0);
        let (o, resume) = outcome(Some(&done), None, None, "schedule");
        assert_eq!((o.status, o.level, resume), ("finished", Level::Ok, false));
        let (o, _) = outcome(Some(&file(true, false, 2)), None, None, "manual");
        assert_eq!((o.status, o.level), ("finished", Level::Warning));

        // Paused at the end of its hours, or from the UI.
        let stopped = file(false, true, 0);
        let (o, _) = outcome(
            Some(&stopped),
            Some(&failed()),
            Some("schedule"),
            "schedule",
        );
        assert_eq!((o.status, o.paused_by), ("paused", Some("schedule")));
        let (o, _) = outcome(Some(&stopped), Some(&failed()), Some("user"), "schedule");
        assert_eq!((o.status, o.paused_by), ("paused", Some("user")));
        let (o, _) = outcome(Some(&stopped), Some(&failed()), Some("cancel"), "manual");
        assert_eq!(o.status, "canceled");

        // The agent restarted: a scheduled scrub waits for its hours, a manual one goes on at once.
        let (o, resume) = outcome(Some(&stopped), None, None, "schedule");
        assert_eq!(
            (o.status, o.paused_by, resume),
            ("paused", Some("schedule"), false)
        );
        let (_, resume) = outcome(Some(&stopped), None, None, "manual");
        assert!(resume);

        // Canceled by something else, or failed: btrfs-progs marks both canceled (and finished), `btrfs scrub`
        // tells them apart.
        let canceled = Exit {
            success: false,
            message: "scrub canceled for 00000000-0000-4000-8000-000000000001".to_owned(),
        };
        let (o, _) = outcome(Some(&stopped), Some(&canceled), None, "manual");
        assert_eq!(o.status, "canceled");
        let (o, _) = outcome(Some(&file(true, true, 0)), Some(&canceled), None, "manual");
        assert_eq!(o.status, "canceled");
        let (o, _) = outcome(
            Some(&file(true, true, 0)),
            Some(&failed()),
            None,
            "schedule",
        );
        assert_eq!(o.status, "failed");
        assert_eq!(o.note.as_deref(), Some("ERROR: scrub is already running"));
        // Paused by Spindle, though btrfs-progs marks the device finished.
        let (o, _) = outcome(
            Some(&file(true, true, 0)),
            Some(&canceled),
            Some("schedule"),
            "schedule",
        );
        assert_eq!(o.status, "paused");
        let (o, _) = outcome(None, Some(&failed()), None, "manual");
        assert_eq!(o.status, "failed");
        assert_eq!(o.note.as_deref(), Some("ERROR: scrub is already running"));
    }

    #[test]
    fn a_scrub_resumed_by_hand_is_manual() {
        // Paused when its hours ended (or from the UI), then resumed from the UI outside them: the schedule must
        // not pause it again.
        assert_eq!(resumed_origin("schedule", true), "manual");
        assert_eq!(resumed_origin("manual", true), "manual");
        // Resumed by the schedule when its hours begin, or after the agent restarted: it stays what it was.
        assert_eq!(resumed_origin("schedule", false), "schedule");
        assert_eq!(resumed_origin("manual", false), "manual");
    }

    #[test]
    fn scrubs_something_else_runs() {
        // Updated at 2000.
        assert_eq!(external_status(&file(true, false, 0), 2010), "finished");
        assert_eq!(external_status(&file(true, true, 0), 2010), "canceled");
        assert_eq!(external_status(&file(false, true, 0), 2010), "canceled");
        assert_eq!(external_status(&file(false, false, 0), 2010), "running");
        assert_eq!(
            external_status(&file(false, false, 0), 2000 + STALE),
            "interrupted"
        );
    }

    #[tokio::test]
    async fn only_whole_scrubs_count_as_run() {
        let dir =
            std::env::temp_dir().join(format!("spindle-scrub-{}-{}", std::process::id(), now()));
        let pool = db::open(&dir.join("test.db")).await.unwrap();
        sqlx::query!(
            "INSERT INTO filesystems (id, fsid, first_seen, last_seen) VALUES (1, 'x', 0, 0)"
        )
        .execute(&pool)
        .await
        .unwrap();
        let add = |started: i64, status: &'static str, done: i64, csum: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query!(
                    "INSERT INTO scrubs (filesystem_id, origin, started_at, status, bytes_total, bytes_done,
                                         csum_errors)
                     VALUES (1, 'schedule', ?, ?, 100, ?, ?)",
                    started,
                    status,
                    done,
                    csum
                )
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        assert_eq!(
            latest_scrub(&pool, 1, Which::Completed).await.unwrap(),
            None
        );
        // Done, with errors found: it counts.
        add(100, "finished", 100, 3).await;
        // Canceled halfway, and two that read nothing.
        add(200, "canceled", 50, 0).await;
        add(300, "failed", 0, 0).await;
        add(400, "canceled", 0, 0).await;
        let started = |w| {
            let pool = pool.clone();
            async move { latest_scrub(&pool, 1, w).await.unwrap().map(|(_, s)| s) }
        };
        assert_eq!(started(Which::Completed).await, Some(100));
        assert_eq!(started(Which::Checked).await, Some(200));
    }
}

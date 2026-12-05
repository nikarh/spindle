//! btrfs scrubs, run by the agent one at a time: started, paused (when their hours end, or from the UI), resumed and
//! canceled here, and followed through the agent's `ScrubStatus` until they are over. Scrubs something else runs are
//! noticed in btrfs-progs' status file.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use sqlx::SqlitePool;

use spindle_varlink::agent::{AgentError, Exit, ScrubLog};

use crate::agent::{CallError, Filesystem, ScrubFile, ScrubState};
use crate::api::ScrubErrors;
use crate::app::{App, Watched};
use crate::db::{self, now};
use crate::health::Level;
use crate::notify::{self, Phase};

/// How often a running scrub's progress is read.
const SCRUB_POLL: Duration = Duration::from_secs(15);

/// What a scrub's row says, for its notification.
struct ScrubRow {
    status: String,
    started_at: i64,
    bytes_done: i64,
    bytes_total: i64,
    read_errors: i64,
    csum_errors: i64,
    verify_errors: i64,
    super_errors: i64,
    uncorrectable_errors: i64,
    corrected_errors: i64,
}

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
    /// job runs on one of its disks (a scrub of another filesystem on it, an extended self-test).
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
            if matches!(e, CallError::Refused(AgentError::Busy { .. })) {
                return self.found_running(fs_id, message).await;
            }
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
            let fs = self.filesystem_title(fs_id).await;
            self.notifier
                .send(&notify::scrub_finished(&notify::ScrubEnd {
                    fs: &fs,
                    filesystem_id: fs_id,
                    status: "failed",
                    secs: None,
                    bytes_done: 0,
                    bytes_total: used,
                    errors: &ScrubErrors::default(),
                    note: Some(&message),
                }));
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
        let fs = self.filesystem_title(fs_id).await;
        self.notifier
            .send(&notify::scrub_started(&fs, fs_id, origin, used));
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
            if matches!(e, CallError::Refused(AgentError::Busy { .. })) {
                return self.found_running(fs_id, e.to_string()).await;
            }
            // btrfs ran and refused (nothing to resume: btrfs-progs lost its place): the paused scrub is over. Refused
            // by the agent (busy: btrfs is scrubbing already, or the agent stops), it stays paused.
            if let CallError::Refused(refusal @ AgentError::Failed { .. }) = &e {
                let message = refusal.to_string();
                let before = self.scrub_row(scrub_id).await;
                let _ = sqlx::query!(
                    "UPDATE scrubs SET status = 'interrupted', paused_by = NULL, finished_at = ?, message = ?
                     WHERE id = ?",
                    now(),
                    message,
                    scrub_id
                )
                .execute(&self.pool)
                .await;
                self.notify_end(fs_id, before, "interrupted", None, Some(&message))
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
            let before = self.scrub_row(scrub_id).await;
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
            self.notify_end(fs_id, before, "canceled", None, None).await;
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
        // The kernel's last progress, and when it was seen: what the scrub got to once it is over, and since when the
        // kernel's log has its end.
        let mut last: Option<ScrubFile> = None;
        let mut last_seen = now();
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
            // The status file still holds the previous scrub until btrfs-progs writes the new one; one something else
            // runs has none the agent can read, only the kernel's progress.
            let own = origin != "external";
            let file = state
                .file
                .filter(|f| own && since.is_none_or(|since| f.started() >= since - 5));
            // Running: the agent's `btrfs scrub`, or the kernel's scrub (an agent's restart leaves it running).
            if state.running || state.kernel.is_some() {
                if let Some(progress) = further(file.as_ref(), state.kernel.as_ref()) {
                    let (errors, per_device) = scrub_errors(progress);
                    let _ = update_scrub(
                        &self.pool,
                        scrub_id,
                        "running",
                        None,
                        progress.bytes_done(),
                        &errors,
                        &per_device,
                        None,
                    )
                    .await;
                    self.notify();
                }
                if state.kernel.is_some() {
                    last = state.kernel;
                    last_seen = now();
                }
                continue;
            }
            let stop = self.runtime().scrubs.get(&fs_id).and_then(|w| w.stop);
            // btrfs-progs recorded how it ended, or the agent saw its `btrfs scrub` end.
            let recorded = state.exited.is_some()
                || file.as_ref().is_some_and(|f| f.finished() || f.canceled());
            // Else the kernel's log says, for every device the kernel was seen scrubbing.
            let logged = last.as_ref().and_then(|last| {
                kernel_end(&state.kernel_log, last.devices.keys(), last_seen - 30)
                    .map(|status| as_recorded(further(file.as_ref(), Some(last)), status))
            });
            let (outcome, resume, file) = match logged {
                Some((logged, exit)) if !(own && recorded) => {
                    let (o, resume) = outcome(Some(&logged), exit.as_ref(), stop, origin);
                    (o, resume, Some(logged))
                }
                _ if own => {
                    let (o, resume) = outcome(file.as_ref(), state.exited.as_ref(), stop, origin);
                    (o, resume, file)
                }
                _ => (external_outcome(last.as_ref(), stop), false, last),
            };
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
        let before = self.scrub_row(scrub_id).await;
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
        let read = (bytes_done > 0).then_some(bytes_done);
        let note = if outcome.status == "ended" {
            Some("Run outside Spindle: whether it read everything isn't known.")
        } else {
            outcome.note.as_deref()
        };
        self.notify_end(fs_id, before, outcome.status, Some((read, &errors)), note)
            .await;
    }

    /// A scrub's row as it is, before it changes: its status, start and bytes.
    async fn scrub_row(&self, scrub_id: i64) -> Option<ScrubRow> {
        sqlx::query_as!(
            ScrubRow,
            r#"SELECT status, started_at, bytes_done, bytes_total, read_errors, csum_errors, verify_errors,
                      super_errors, uncorrectable_errors, corrected_errors
               FROM scrubs WHERE id = ?"#,
            scrub_id
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
    }

    /// Notifies that a scrub is over, if this is its end ([`notify::scrub_change`]): `before` is its row before,
    /// `found` what it read and found when that is known now, else the row's.
    async fn notify_end(
        &self,
        fs_id: i64,
        before: Option<ScrubRow>,
        status: &str,
        found: Option<(Option<i64>, &ScrubErrors)>,
        note: Option<&str>,
    ) {
        let Some(before) = before else { return };
        if notify::scrub_change(Some(&before.status), status) != Some(Phase::Finish) {
            return;
        }
        let stored = ScrubErrors {
            read_errors: before.read_errors,
            csum_errors: before.csum_errors,
            verify_errors: before.verify_errors,
            super_errors: before.super_errors,
            uncorrectable_errors: before.uncorrectable_errors,
            corrected_errors: before.corrected_errors,
        };
        let (bytes_done, errors) = match found {
            Some((read, errors)) => (read.unwrap_or(before.bytes_done), errors),
            None => (before.bytes_done, &stored),
        };
        let fs = self.filesystem_title(fs_id).await;
        self.notifier
            .send(&notify::scrub_finished(&notify::ScrubEnd {
                fs: &fs,
                filesystem_id: fs_id,
                status,
                secs: Some(now() - before.started_at),
                bytes_done,
                bytes_total: before.bytes_total,
                errors,
                note,
            }));
    }

    /// A filesystem as notifications name it: its label, else its fsid.
    async fn filesystem_title(&self, fs_id: i64) -> String {
        sqlx::query!("SELECT label, fsid FROM filesystems WHERE id = ?", fs_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .map_or_else(
                || "a filesystem".to_owned(),
                |r| notify::filesystem_name(&r.label, &r.fsid),
            )
    }

    /// A scrub the kernel runs that Spindle doesn't follow, found with every reading of the filesystems.
    pub async fn check_external_scrub(self: &Arc<Self>, fs_id: i64, fs: &Filesystem) {
        if self.runtime().scrubs.contains_key(&fs_id) {
            return;
        }
        let Ok(state) = self.agent.scrub_status(&fs.fsid).await else {
            return;
        };
        let result = if state.running || state.kernel.is_some() {
            self.follow_found_scrub(fs_id, fs, &state).await.map(|_| ())
        } else {
            self.end_lost_external_scrubs(fs_id).await
        };
        if let Err(e) = result {
            tracing::error!(fsid = %fs.fsid, error = %e, "Following a scrub failed");
        }
    }

    /// Follows a scrub found running: Spindle's own when the agent's btrfs-progs records it unfinished and it is one
    /// Spindle knows by its start (lost track of when Spindle or the agent restarted, or paused or ended by mistake),
    /// which is taken up again as it was, as if it never stopped; else one something else started, noted as
    /// `external`. Returns whether it was Spindle's own.
    async fn follow_found_scrub(
        self: &Arc<Self>,
        fs_id: i64,
        fs: &Filesystem,
        state: &ScrubState,
    ) -> Result<bool, sqlx::Error> {
        if let Some(file) = state
            .file
            .as_ref()
            .filter(|f| !f.finished() && !f.canceled())
        {
            let started = file.started();
            let known = sqlx::query!(
                r#"SELECT id AS "id!", origin FROM scrubs
                   WHERE filesystem_id = ? AND origin != 'external' AND ABS(started_at - ?) < 120
                   ORDER BY started_at DESC LIMIT 1"#,
                fs_id,
                started
            )
            .fetch_optional(&self.pool)
            .await?;
            if let Some(row) = known {
                sqlx::query!(
                    "UPDATE scrubs SET status = 'running', paused_by = NULL, finished_at = NULL, message = ''
                     WHERE id = ?",
                    row.id
                )
                .execute(&self.pool)
                .await?;
                tracing::info!(fsid = %fs.fsid, scrub = row.id, "Following again a scrub that went on running");
                self.spawn_watch(fs_id, row.id, fs.fsid.clone(), row.origin, None);
                self.notify();
                return Ok(true);
            }
        }
        let ts = now();
        let running = sqlx::query_scalar!(
            r#"SELECT id AS "id!" FROM scrubs WHERE filesystem_id = ? AND origin = 'external' AND status = 'running'
               ORDER BY started_at DESC LIMIT 1"#,
            fs_id
        )
        .fetch_optional(&self.pool)
        .await?;
        let id = if let Some(id) = running {
            id
        } else {
            let used = fs.used;
            let ts = kernel_start(&state.kernel_log).unwrap_or(ts);
            let id = sqlx::query_scalar!(
                r#"INSERT INTO scrubs (filesystem_id, origin, started_at, status, bytes_total)
                   VALUES (?, 'external', ?, 'running', ?) RETURNING id AS "id!""#,
                fs_id,
                ts,
                used
            )
            .fetch_one(&self.pool)
            .await?;
            db::event(
                &self.pool,
                ts,
                None,
                Some(fs_id),
                "scrub",
                Level::Ok,
                "Scrub started outside Spindle",
            )
            .await?;
            let name = notify::filesystem_name(&fs.label, &fs.fsid);
            self.notifier
                .send(&notify::scrub_started(&name, fs_id, "external", used));
            id
        };
        self.spawn_watch(fs_id, id, fs.fsid.clone(), "external".to_owned(), None);
        self.notify();
        Ok(false)
    }

    /// Scrubs something else ran that were running when Spindle stopped, and ended meanwhile.
    async fn end_lost_external_scrubs(&self, fs_id: i64) -> Result<(), sqlx::Error> {
        let ended = sqlx::query_as!(
            ScrubRow,
            r#"UPDATE scrubs SET status = 'ended', finished_at = ?, message = ?
               WHERE filesystem_id = ? AND origin = 'external' AND status = 'running'
               RETURNING 'running' AS "status!: String", started_at, bytes_done, bytes_total, read_errors,
                         csum_errors, verify_errors, super_errors, uncorrectable_errors, corrected_errors"#,
            now(),
            EXTERNAL_END,
            fs_id
        )
        .fetch_all(&self.pool)
        .await?;
        let any = !ended.is_empty();
        for row in ended {
            self.notify_end(fs_id, Some(row), "ended", None, Some(EXTERNAL_END))
                .await;
        }
        if any {
            self.notify();
        }
        Ok(())
    }

    /// After the agent refused to start or resume a scrub because btrfs scrubs already: that scrub is followed, and
    /// shown. `Ok` when it is the one asked for (Spindle's own, going on).
    async fn found_running(self: &Arc<Self>, fs_id: i64, refusal: String) -> Result<(), String> {
        let fs = self
            .runtime()
            .filesystems
            .get(&fs_id)
            .cloned()
            .ok_or("the filesystem isn't present")?;
        let state = self.agent.scrub_status(&fs.fsid).await?;
        if !state.running && state.kernel.is_none() {
            return Err(refusal);
        }
        match self.follow_found_scrub(fs_id, &fs, &state).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(
                "btrfs is already scrubbing this filesystem, started outside Spindle: it shows as running".to_owned(),
            ),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Of btrfs-progs' file and the kernel's progress, the one further along: btrfs-progs counts from the scrub's start
/// (the kernel from its last resume), but its file stands still once its process is gone.
fn further<'a>(
    file: Option<&'a ScrubFile>,
    kernel: Option<&'a ScrubFile>,
) -> Option<&'a ScrubFile> {
    match (file, kernel) {
        (Some(f), Some(k)) => Some(if k.bytes_done() > f.bytes_done() {
            k
        } else {
            f
        }),
        (f, k) => f.or(k),
    }
}

/// How the kernel's log says a scrub ended: the status of every device's end since `since` (0 when all finished,
/// else a cancel's or a failure's), or `None` while one is missing.
fn kernel_end<'a>(
    log: &[ScrubLog],
    devids: impl Iterator<Item = &'a String>,
    since: i64,
) -> Option<i64> {
    let mut statuses = Vec::new();
    for devid in devids {
        let devid: i64 = devid.parse().ok()?;
        let status = log
            .iter()
            .filter(|l| l.devid == devid && l.at >= since)
            .find_map(|l| l.status)?;
        statuses.push(status);
    }
    if statuses.is_empty() {
        return None;
    }
    Some(if statuses.iter().all(|s| *s == 0) {
        0
    } else if statuses.contains(&ECANCELED) {
        ECANCELED
    } else {
        statuses.into_iter().find(|s| *s != 0).unwrap_or_default()
    })
}

/// `-ECANCELED`: the status of a scrub's end when it was canceled.
const ECANCELED: i64 = -125;

/// A scrub's end as btrfs-progs would have recorded it, from its last progress and the kernel's status: finished, or
/// canceled, or failed (`btrfs scrub`'s exit says why).
fn as_recorded(progress: Option<&ScrubFile>, status: i64) -> (ScrubFile, Option<Exit>) {
    let mut file = progress.cloned().unwrap_or_default();
    for device in file.devices.values_mut() {
        device.finished = true;
        device.canceled = status != 0;
    }
    let exit = (status != 0 && status != ECANCELED).then(|| Exit {
        success: false,
        message: format!("the kernel ended the scrub with status {status}"),
    });
    (file, exit)
}

/// When a scrub something else runs started, from the kernel's log: its devices' latest starts.
fn kernel_start(log: &[ScrubLog]) -> Option<i64> {
    log.iter()
        .filter(|l| l.status.is_none())
        .map(|l| l.at)
        .min()
}

/// What an external scrub's row says once it is over.
const EXTERNAL_END: &str =
    "Run outside Spindle, and how it ended isn't in the kernel's log any more";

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

/// How a scrub something else ran ended: only the kernel's progress was seen, so whether it read everything or was
/// canceled isn't known (`ended`), unless Spindle canceled it.
fn external_outcome(last: Option<&ScrubFile>, stop: Option<&'static str>) -> Outcome {
    if stop.is_some() {
        return Outcome {
            status: "canceled",
            paused_by: None,
            level: Level::Notice,
            text: "Scrub canceled".to_owned(),
            note: None,
        };
    }
    let errors = last.map_or_default(scrub_errors).0;
    Outcome {
        status: "ended",
        paused_by: None,
        level: if errors.uncorrectable_errors > 0 {
            Level::Failing
        } else if errors.total() > 0 {
            Level::Warning
        } else {
            Level::Ok
        },
        text: if errors.total() == 0 {
            "Scrub ended (outside Spindle): no errors seen".to_owned()
        } else {
            format!("Scrub ended (outside Spindle): {} errors", errors.total())
        },
        note: Some(EXTERNAL_END.to_owned()),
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
    } else if exited.is_none() && file.is_some() && !canceled {
        // Neither btrfs-progs nor the kernel scrubs on, and btrfs-progs didn't record an end: its process was
        // killed (the host restarted, say). A scheduled scrub goes on in its hours, a manual one at once.
        resume = origin != "schedule";
        Outcome {
            status: "paused",
            paused_by: Some("schedule"),
            level: Level::Notice,
            text: "Scrub stopped unfinished: it will be resumed".to_owned(),
            note: Some("Stopped unfinished".to_owned()),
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

        // btrfs-progs was killed before it recorded an end (the kernel scrubs no more either): a scheduled scrub
        // waits for its hours, a manual one goes on at once.
        let killed = file(false, false, 0);
        let (o, resume) = outcome(Some(&killed), None, None, "schedule");
        assert_eq!(
            (o.status, o.paused_by, resume),
            ("paused", Some("schedule"), false)
        );
        let (_, resume) = outcome(Some(&killed), None, None, "manual");
        assert!(resume);
        // Canceled by something else while the agent restarted.
        let (o, resume) = outcome(Some(&stopped), None, None, "manual");
        assert_eq!((o.status, resume), ("canceled", false));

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
    fn how_the_kernel_says_a_scrub_ended() {
        let log = |devid, at, status| ScrubLog { devid, at, status };
        let devids = ["1".to_owned(), "2".to_owned()];
        let finished = [log(1, 90, None), log(1, 110, Some(0)), log(2, 120, Some(0))];
        assert_eq!(kernel_end(&finished, devids.iter(), 100), Some(0));
        // An end from before (a pause) doesn't count; one device not ended yet: not known.
        let half = [log(1, 50, Some(ECANCELED)), log(2, 120, Some(0))];
        assert_eq!(kernel_end(&half, devids.iter(), 100), None);
        let canceled = [log(1, 110, Some(0)), log(2, 120, Some(ECANCELED))];
        assert_eq!(kernel_end(&canceled, devids.iter(), 100), Some(ECANCELED));
        let failed = [log(1, 110, Some(-5)), log(2, 120, Some(0))];
        assert_eq!(kernel_end(&failed, devids.iter(), 100), Some(-5));

        // As btrfs-progs would have recorded it: finished counts as a finished scrub.
        let (done, exit) = as_recorded(Some(&file(false, false, 0)), 0);
        let (o, resume) = outcome(Some(&done), exit.as_ref(), None, "manual");
        assert_eq!((o.status, resume), ("finished", false));
        let (stopped, exit) = as_recorded(Some(&file(false, false, 0)), ECANCELED);
        assert_eq!(
            outcome(Some(&stopped), exit.as_ref(), None, "manual")
                .0
                .status,
            "canceled"
        );
        let (broke, exit) = as_recorded(Some(&file(false, false, 0)), -5);
        assert_eq!(
            outcome(Some(&broke), exit.as_ref(), None, "manual")
                .0
                .status,
            "failed"
        );
        assert_eq!(kernel_start(&finished), Some(90));
    }

    #[test]
    fn scrubs_something_else_runs() {
        assert_eq!(external_outcome(None, None).status, "ended");
        assert_eq!(external_outcome(None, Some("user")).status, "canceled");
        let seen = file(false, false, 2);
        assert_eq!(external_outcome(Some(&seen), None).level, Level::Warning);
    }

    #[tokio::test]
    async fn a_scrub_is_notified_once_when_it_ends() {
        use crate::app::notify_tests::{app, drain, pool};

        let pool = pool("notify-scrubs").await;
        sqlx::query!(
            "INSERT INTO filesystems (id, fsid, label, first_seen, last_seen) VALUES (1, 'x', 'archive', 0, 0)"
        )
        .execute(&pool)
        .await
        .unwrap();
        let started = now() - 3600;
        for (id, origin) in [(1, "schedule"), (2, "external"), (3, "external")] {
            sqlx::query!(
                "INSERT INTO scrubs (id, filesystem_id, origin, started_at, status, bytes_total)
                 VALUES (?, 1, ?, ?, 'running', 1000000000000)",
                id,
                origin,
                started
            )
            .execute(&pool)
            .await
            .unwrap();
        }
        let (app, mut messages) = app(&pool);
        let done = file(true, false, 0);
        let finished = || outcome(Some(&done), None, None, "schedule").0;

        // Paused at the end of its hours: not an end.
        let paused = outcome(
            Some(&file(false, true, 0)),
            None,
            Some("schedule"),
            "schedule",
        )
        .0;
        app.end_scrub(1, 1, Some(&done), paused).await;
        assert_eq!(drain(&mut messages), []);
        // Resumed (or taken up again after a restart), then finished: once, however often its end is seen.
        sqlx::query!("UPDATE scrubs SET status = 'running' WHERE id = 1")
            .execute(&pool)
            .await
            .unwrap();
        app.end_scrub(1, 1, Some(&done), finished()).await;
        app.end_scrub(1, 1, Some(&done), finished()).await;
        let sent = drain(&mut messages);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "Scrub of archive finished: no errors");
        assert!(sent[0].message.starts_with("Read 100 B in 1 h"));

        // A scrub something else ran ended while Spindle wasn't looking: once, also after a restart.
        app.end_scrub(1, 3, None, external_outcome(None, None))
            .await;
        app.end_lost_external_scrubs(1).await.unwrap();
        let (app, mut more) = crate::app::notify_tests::app(&pool);
        app.end_lost_external_scrubs(1).await.unwrap();
        let sent = drain(&mut messages);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].title, "Scrub of archive ended");
        assert_eq!(sent[1].title, "Scrub of archive ended");
        assert_eq!(drain(&mut more), []);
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

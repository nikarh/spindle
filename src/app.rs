//! The agent: reads disks on an interval, keeps their self-tests and btrfs scrubs on schedule, and tells the UI when
//! something changed.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{Notify, watch};

use crate::btrfs::{self, Filesystem};
use crate::config::{Config, Hours};
use crate::db::{self, now};
use crate::health::Level;
use crate::smart::{self, Report, Smartctl, State, TestKind};

/// How often a disk running a self-test is read, for its progress.
const TEST_POLL: Duration = Duration::from_mins(5);
/// How often a running scrub's progress is read.
const SCRUB_POLL: Duration = Duration::from_secs(15);

/// How a scrub is taken on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    /// `btrfs scrub start`.
    New,
    /// `btrfs scrub resume`: one canceled when the agent stopped.
    Resume,
    /// One still running (or finished) after the agent restarted: only its status file is followed.
    Adopt,
}
/// How long a task that failed to start waits before the schedule tries it again.
const RETRY: i64 = 6 * 3600;

#[derive(Debug, Clone, Default)]
pub struct Disk {
    pub id: Option<i64>,
    pub path: PathBuf,
    /// `ok`, `standby` or `error`.
    pub state: String,
    pub error: Option<String>,
    pub last_read: Option<i64>,
    pub power_on_hours: Option<i64>,
    pub testing: bool,
    pub supports_tests: bool,
}

#[derive(Debug, Default)]
pub struct Runtime {
    /// By kernel name.
    pub disks: BTreeMap<String, Disk>,
    /// Filesystems found, by their row id.
    pub filesystems: BTreeMap<i64, Filesystem>,
    /// Scrubs running now: filesystem id → scrub id.
    pub scrubs: HashMap<i64, i64>,
    /// When a scheduled task last failed to start: (task, id) → time.
    pub failed: HashMap<(String, i64), i64>,
}

pub struct App {
    pub config: Config,
    pub pool: SqlitePool,
    pub smartctl: Smartctl,
    pub btrfs: btrfs::Paths,
    pub host: String,
    pub runtime: Mutex<Runtime>,
    changed: watch::Sender<u64>,
    wake: Notify,
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map_or_default(|h| h.trim().to_owned())
}

/// Disks the kernel lists, by name, except virtual ones and those excluded.
fn list_disks(config: &Config) -> BTreeMap<String, PathBuf> {
    if !config.smart.devices.is_empty() {
        return config
            .smart
            .devices
            .iter()
            .filter_map(|path| {
                Some((
                    path.file_name()?.to_string_lossy().into_owned(),
                    path.clone(),
                ))
            })
            .collect();
    }
    let skip = [
        "loop", "ram", "zram", "dm-", "md", "sr", "nbd", "fd", "mmcblk", "vd", "xvd", "zd", "pmem",
    ];
    std::fs::read_dir(config.paths.sysfs.join("block"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !skip.iter().any(|s| name.starts_with(s)))
        .filter(|name| !config.smart.exclude.contains(name))
        .map(|name| {
            let path = PathBuf::from("/dev").join(&name);
            (name, path)
        })
        .collect()
}

impl App {
    pub fn new(config: Config, pool: SqlitePool) -> Arc<Self> {
        let smartctl = Smartctl {
            program: config.paths.smartctl.clone(),
        };
        let btrfs = config.btrfs();
        Arc::new(Self {
            config,
            pool,
            smartctl,
            btrfs,
            host: hostname(),
            runtime: Mutex::default(),
            changed: watch::Sender::new(0),
            wake: Notify::new(),
        })
    }

    pub fn changed(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn notify(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn runtime(&self) -> std::sync::MutexGuard<'_, Runtime> {
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs until the process ends: readings, the schedule, and the scrubs left from before.
    pub async fn run(self: &Arc<Self>) {
        self.recover().await;
        let poll = Arc::clone(self);
        tokio::spawn(async move { poll.poll_loop().await });
        let schedule = Arc::clone(self);
        tokio::spawn(async move { schedule.schedule_loop().await });
    }

    async fn poll_loop(self: Arc<Self>) {
        loop {
            self.poll().await;
            let testing = self.runtime().disks.values().any(|d| d.testing);
            let wait = if testing {
                TEST_POLL.min(self.config.smart.interval)
            } else {
                self.config.smart.interval
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.wake.notified() => {}
            }
        }
    }

    /// Reads every disk, then the filesystems.
    pub async fn poll(self: &Arc<Self>) {
        let listed = list_disks(&self.config);
        {
            let mut runtime = self.runtime();
            runtime.disks.retain(|name, _| listed.contains_key(name));
        }
        for (name, path) in listed {
            self.read_disk(&name, &path).await;
        }
        self.read_filesystems().await;
        self.notify();
    }

    async fn read_disk(&self, name: &str, path: &Path) {
        let ts = now();
        let result = self.smartctl.read(path).await;
        let known = self.runtime().disks.get(name).and_then(|d| d.id);
        let report = match result {
            Ok(report) if report.state == State::Ok && !report.ident.is_empty() => report,
            Ok(report) => {
                // Asleep, or unreadable: note it against the disk this name had.
                let (state, error) = match report.state {
                    State::Standby => ("standby", None),
                    State::Error(e) => ("error", Some(e)),
                    State::Ok => (
                        "error",
                        Some("the disk reports no identity (WWN or serial)".to_owned()),
                    ),
                };
                // Not a disk smartctl can read at all, and never was: not one to show.
                if known.is_none() && state == "error" {
                    tracing::debug!(name, error = ?error, "Not a disk smartctl reads");
                    return;
                }
                self.observe(name, path, known, ts, state, error).await;
                return;
            }
            Err(e) => {
                tracing::warn!(name, error = %e, "Reading a disk failed");
                if known.is_some() {
                    self.observe(name, path, known, ts, "error", Some(e)).await;
                }
                return;
            }
        };
        if let Err(e) = self.store_report(name, path, ts, &report).await {
            tracing::error!(name, error = %e, "Storing a disk's readings failed");
        }
    }

    async fn observe(
        &self,
        name: &str,
        path: &Path,
        id: Option<i64>,
        ts: i64,
        state: &str,
        error: Option<String>,
    ) {
        if let Some(id) = id {
            let _ = sqlx::query!(
                "INSERT OR REPLACE INTO observations (device_id, ts, state) VALUES (?, ?, ?)",
                id,
                ts,
                state
            )
            .execute(&self.pool)
            .await;
        }
        let mut runtime = self.runtime();
        let disk = runtime.disks.entry(name.to_owned()).or_default();
        disk.id = id;
        path.clone_into(&mut disk.path);
        state.clone_into(&mut disk.state);
        disk.error = error;
        disk.last_read = Some(ts);
    }

    async fn store_report(
        &self,
        name: &str,
        path: &Path,
        ts: i64,
        report: &Report,
    ) -> Result<(), sqlx::Error> {
        let existing = sqlx::query_scalar!("SELECT id FROM devices WHERE ident = ?", report.ident)
            .fetch_optional(&self.pool)
            .await?;
        let id = if let Some(id) = existing {
            sqlx::query!(
                "UPDATE devices SET protocol = ?, model = ?, family = ?, serial = ?, firmware = ?, capacity = ?,
                        rotation = ?, name = ?, last_seen = ?, last_report = ?
                 WHERE id = ?",
                report.protocol,
                report.model,
                report.family,
                report.serial,
                report.firmware,
                report.capacity,
                report.rotation,
                name,
                ts,
                report.json,
                id
            )
            .execute(&self.pool)
            .await?;
            id
        } else {
            let id = sqlx::query_scalar!(
                r#"INSERT INTO devices (ident, protocol, model, family, serial, firmware, capacity, rotation, name,
                                        first_seen, last_seen, last_report)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id AS "id!""#,
                report.ident,
                report.protocol,
                report.model,
                report.family,
                report.serial,
                report.firmware,
                report.capacity,
                report.rotation,
                name,
                ts,
                ts,
                report.json
            )
            .fetch_one(&self.pool)
            .await?;
            let message = format!("{} ({}) appeared as {name}", report.model, report.serial);
            db::event(
                &self.pool,
                ts,
                Some(id),
                None,
                "device",
                Level::Ok,
                &message,
            )
            .await?;
            tracing::info!(name, model = %report.model, serial = %report.serial, "A new disk");
            id
        };
        let mut latest = db::latest(&self.pool, id).await?;
        let events = db::record(&self.pool, id, ts, &report.readings, &mut latest).await?;
        if events > 0 {
            tracing::info!(name, events, "Values changed");
        }
        sqlx::query!(
            "INSERT OR REPLACE INTO observations (device_id, ts, state) VALUES (?, ?, 'ok')",
            id,
            ts
        )
        .execute(&self.pool)
        .await?;
        let power_on_hours = report
            .readings
            .iter()
            .find(|r| r.key == "power_on_hours")
            .and_then(|r| r.raw);
        let testing = self.sync_tests(id, report, ts, power_on_hours).await?;
        let mut runtime = self.runtime();
        let disk = runtime.disks.entry(name.to_owned()).or_default();
        disk.id = Some(id);
        path.clone_into(&mut disk.path);
        "ok".clone_into(&mut disk.state);
        disk.error = None;
        disk.last_read = Some(ts);
        disk.power_on_hours = power_on_hours;
        disk.testing = testing;
        disk.supports_tests = report.self_test.supported;
        Ok(())
    }

    /// Brings the self-tests table in line with what the disk says: progress of the running test, results of
    /// finished ones, and tests in its log that something else ran. Returns whether a test runs.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the data, step by step"
    )]
    async fn sync_tests(
        &self,
        id: i64,
        report: &Report,
        ts: i64,
        poh: Option<i64>,
    ) -> Result<bool, sqlx::Error> {
        let st = &report.self_test;
        let running = sqlx::query!(
            r#"SELECT id AS "id!", kind, lifetime_hours FROM self_tests WHERE device_id = ? AND status = 'running'"#,
            id
        )
        .fetch_all(&self.pool)
        .await?;
        if let Some(remaining) = st.remaining {
            if running.is_empty() {
                // Something else started it.
                sqlx::query!(
                    "INSERT INTO self_tests (device_id, kind, origin, started_at, status, remaining, lifetime_hours)
                     VALUES (?, 'unknown', 'drive', ?, 'running', ?, ?)",
                    id,
                    ts,
                    remaining,
                    poh
                )
                .execute(&self.pool)
                .await?;
            }
            for test in &running {
                sqlx::query!(
                    "UPDATE self_tests SET remaining = ? WHERE id = ?",
                    remaining,
                    test.id
                )
                .execute(&self.pool)
                .await?;
            }
        } else {
            for test in &running {
                let since = test.lifetime_hours.unwrap_or_default();
                let entry = st.log.iter().find(|e| {
                    !e.running
                        && e.lifetime_hours >= since
                        && (test.kind == "unknown"
                            || e.kind.map(TestKind::as_str) == Some(test.kind.as_str()))
                });
                let (status, message, hours, lba) = match entry {
                    Some(e) if e.passed => {
                        ("passed", e.status.clone(), Some(e.lifetime_hours), None)
                    }
                    Some(e) if e.aborted => {
                        ("aborted", e.status.clone(), Some(e.lifetime_hours), None)
                    }
                    Some(e) => (
                        "failed",
                        e.status.clone(),
                        Some(e.lifetime_hours),
                        e.failing_lba,
                    ),
                    None => (
                        "unknown",
                        "The disk's log has no entry for it.".to_owned(),
                        test.lifetime_hours,
                        None,
                    ),
                };
                let kind = entry
                    .and_then(|e| e.kind)
                    .map_or_else(|| test.kind.clone(), |k| k.as_str().to_owned());
                sqlx::query!(
                    "UPDATE self_tests SET status = ?, message = ?, finished_at = ?, remaining = NULL,
                            lifetime_hours = ?, failing_lba = ?, kind = ?
                     WHERE id = ?",
                    status,
                    message,
                    ts,
                    hours,
                    lba,
                    kind,
                    test.id
                )
                .execute(&self.pool)
                .await?;
                let level = match status {
                    "failed" => Level::Failing,
                    "passed" => Level::Ok,
                    _ => Level::Notice,
                };
                let text = format!("{kind} self-test {status}: {message}");
                db::event(&self.pool, ts, Some(id), None, "test", level, &text).await?;
            }
        }

        // Entries of the disk's log nothing here started (or from before spindle): times reckoned from power-on
        // hours.
        let known: Vec<(String, Option<i64>)> =
            sqlx::query!("SELECT kind, lifetime_hours FROM self_tests WHERE device_id = ? AND status != 'running'", id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .map(|r| (r.kind, r.lifetime_hours))
                .collect();
        for entry in &st.log {
            let Some(kind) = entry.kind else { continue };
            if entry.running
                || known
                    .iter()
                    .any(|(k, h)| k == kind.as_str() && *h == Some(entry.lifetime_hours))
            {
                continue;
            }
            let Some(poh) = poh else { continue };
            // Power-on hours of 16 bits wrap; an entry "from the future" is from before a wrap.
            let ago = (poh - entry.lifetime_hours).rem_euclid(65536);
            let at = ts - ago * 3600;
            let status = if entry.passed {
                "passed"
            } else if entry.aborted {
                "aborted"
            } else {
                "failed"
            };
            let kind = kind.as_str();
            sqlx::query!(
                "INSERT INTO self_tests (device_id, kind, origin, started_at, finished_at, status, message,
                                         lifetime_hours, failing_lba)
                 VALUES (?, ?, 'drive', ?, ?, ?, ?, ?, ?)",
                id,
                kind,
                at,
                at,
                status,
                entry.status,
                entry.lifetime_hours,
                entry.failing_lba
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(st.remaining.is_some())
    }

    async fn read_filesystems(&self) {
        let found = self.btrfs.discover().await;
        let ts = now();
        let names: HashMap<String, i64> = self
            .runtime()
            .disks
            .iter()
            .filter_map(|(name, d)| Some((name.clone(), d.id?)))
            .collect();
        let mut present = BTreeMap::new();
        for fs in found {
            match self.store_filesystem(&fs, &names, ts).await {
                Ok(id) => {
                    present.insert(id, fs);
                }
                Err(e) => {
                    tracing::error!(fsid = %fs.fsid, error = %e, "Storing a filesystem failed");
                }
            }
        }
        self.runtime().filesystems = present;
    }

    async fn store_filesystem(
        &self,
        fs: &Filesystem,
        names: &HashMap<String, i64>,
        ts: i64,
    ) -> Result<i64, sqlx::Error> {
        let members: Vec<serde_json::Value> = fs
            .members
            .iter()
            .map(|m| {
                serde_json::json!({"devid": m.devid, "name": m.name, "device_id": names.get(&m.disk)})
            })
            .collect();
        let members = serde_json::Value::Array(members).to_string();
        let mountpoint = fs
            .mountpoint
            .as_ref()
            .map_or_default(|m| m.display().to_string());
        let id = sqlx::query_scalar!(
            r#"INSERT INTO filesystems (fsid, label, mountpoint, members, first_seen, last_seen)
               VALUES (?, ?, ?, ?, ?, ?)
               ON CONFLICT (fsid) DO UPDATE SET label = excluded.label, mountpoint = excluded.mountpoint,
                                                members = excluded.members, last_seen = excluded.last_seen
               RETURNING id AS "id!""#,
            fs.fsid,
            fs.label,
            mountpoint,
            members,
            ts,
            ts
        )
        .fetch_one(&self.pool)
        .await?;

        // The devices' btrfs error counters are values of the disks they are on.
        for member in &fs.members {
            let Some(device_id) = names.get(&member.disk).copied() else {
                continue;
            };
            let readings: Vec<smart::Reading> = member
                .stats
                .iter()
                .map(|(key, raw)| smart::Reading {
                    key: key.clone(),
                    name: None,
                    raw: Some(*raw),
                    value: None,
                    worst: None,
                    thresh: None,
                    raw_string: None,
                    when_failed: None,
                })
                .collect();
            let mut latest = db::latest(&self.pool, device_id).await?;
            db::record(&self.pool, device_id, ts, &readings, &mut latest).await?;
        }

        // A scrub that something else ran (or runs): btrfs-progs' status file has it.
        let ours = self.runtime().scrubs.contains_key(&id);
        if !ours && let Some(status) = self.btrfs.scrub_status(&fs.fsid) {
            self.note_external_scrub(id, fs, &status).await?;
        }
        Ok(id)
    }

    async fn note_external_scrub(
        &self,
        fs_id: i64,
        fs: &Filesystem,
        status: &btrfs::ScrubStatus,
    ) -> Result<(), sqlx::Error> {
        let started = status.started();
        if started == 0 {
            return Ok(());
        }
        let known = sqlx::query!(
            r#"SELECT id AS "id!", status FROM scrubs WHERE filesystem_id = ? AND ABS(started_at - ?) < 120
               ORDER BY started_at DESC LIMIT 1"#,
            fs_id,
            started
        )
        .fetch_optional(&self.pool)
        .await?;
        let modified = std::fs::metadata(
            self.btrfs
                .status_dir
                .join(format!("scrub.status.{}", fs.fsid)),
        )
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok());
        let running = !status.finished()
            && !status.canceled()
            && modified.is_some_and(|m| m < Duration::from_mins(3));
        let state = if running {
            "running"
        } else if status.finished() {
            "finished"
        } else if status.canceled() {
            "canceled"
        } else {
            "interrupted"
        };
        let finished = (!running).then(|| started + status.duration());
        let (errors, per_device) = scrub_errors(status);
        let bytes_done = status.bytes_done();
        match known {
            // Ours, or already noted and over.
            Some(row) if row.status != "running" => {}
            Some(row) => {
                update_scrub(
                    &self.pool,
                    row.id,
                    state,
                    finished,
                    bytes_done,
                    &errors,
                    &per_device,
                    None,
                )
                .await?;
            }
            None => {
                let used = fs.used;
                let id = sqlx::query_scalar!(
                    r#"INSERT INTO scrubs (filesystem_id, origin, started_at, status, bytes_total)
                       VALUES (?, 'external', ?, 'running', ?) RETURNING id AS "id!""#,
                    fs_id,
                    started,
                    used
                )
                .fetch_one(&self.pool)
                .await?;
                update_scrub(
                    &self.pool,
                    id,
                    state,
                    finished,
                    bytes_done,
                    &errors,
                    &per_device,
                    None,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// After a restart: a scrub that was running stopped with the agent; resume it if so configured.
    async fn recover(self: &Arc<Self>) {
        let stopped = sqlx::query!(
            r#"SELECT s.id AS "id!", s.filesystem_id, f.mountpoint, f.fsid FROM scrubs s
               JOIN filesystems f ON f.id = s.filesystem_id
               WHERE s.status = 'running' AND s.origin != 'external'"#
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        for scrub in stopped {
            let status = self.btrfs.scrub_status(&scrub.fsid);
            let mountpoint = PathBuf::from(&scrub.mountpoint);
            let how = match &status {
                // btrfs-progs outlived the agent: the scrub goes on, or finished meanwhile.
                Some(s) if !s.canceled() => Some(Start::Adopt),
                Some(s)
                    if self.config.scrub.resume
                        && !s.finished()
                        && !scrub.mountpoint.is_empty() =>
                {
                    Some(Start::Resume)
                }
                _ => None,
            };
            if let Some(how) = how {
                tracing::info!(fsid = %scrub.fsid, ?how, "A scrub was running when the agent stopped");
                self.spawn_scrub(scrub.filesystem_id, scrub.id, mountpoint, scrub.fsid, how);
            } else {
                let _ = sqlx::query!(
                    "UPDATE scrubs SET status = 'interrupted', message = 'Stopped with the agent' WHERE id = ?",
                    scrub.id
                )
                .execute(&self.pool)
                .await;
            }
        }
    }

    /// Starts a self-test now.
    pub async fn start_test(
        self: &Arc<Self>,
        device_id: i64,
        kind: TestKind,
        origin: &str,
    ) -> Result<(), String> {
        let (path, poh) = {
            let runtime = self.runtime();
            let disk = runtime
                .disks
                .values()
                .find(|d| d.id == Some(device_id))
                .ok_or("the disk isn't present")?;
            if disk.testing {
                return Err("a self-test is running on this disk".to_owned());
            }
            (disk.path.clone(), disk.power_on_hours)
        };
        self.smartctl.start_test(&path, kind).await?;
        let ts = now();
        let kind = kind.as_str();
        sqlx::query!(
            "INSERT INTO self_tests (device_id, kind, origin, started_at, status, remaining, lifetime_hours)
             VALUES (?, ?, ?, ?, 'running', 100, ?)",
            device_id,
            kind,
            origin,
            ts,
            poh
        )
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        let message = format!("{kind} self-test started ({origin})");
        let _ = db::event(
            &self.pool,
            ts,
            Some(device_id),
            None,
            "test",
            Level::Ok,
            &message,
        )
        .await;
        if let Some(disk) = self
            .runtime()
            .disks
            .values_mut()
            .find(|d| d.id == Some(device_id))
        {
            disk.testing = true;
        }
        tracing::info!(device_id, kind, origin, "Self-test started");
        self.notify();
        Ok(())
    }

    pub async fn abort_test(self: &Arc<Self>, device_id: i64) -> Result<(), String> {
        let path = self
            .runtime()
            .disks
            .values()
            .find(|d| d.id == Some(device_id))
            .map(|d| d.path.clone())
            .ok_or("the disk isn't present")?;
        self.smartctl.abort_test(&path).await?;
        // The next reading records the abort from the disk's log.
        self.wake.notify_one();
        Ok(())
    }

    /// Starts a scrub of a filesystem now.
    pub async fn start_scrub(self: &Arc<Self>, fs_id: i64, origin: &str) -> Result<(), String> {
        let (mountpoint, fsid, used) = {
            let runtime = self.runtime();
            if runtime.scrubs.contains_key(&fs_id) {
                return Err("a scrub of this filesystem is running".to_owned());
            }
            let fs = runtime
                .filesystems
                .get(&fs_id)
                .ok_or("the filesystem isn't present")?;
            let mountpoint = fs
                .mountpoint
                .clone()
                .ok_or("the filesystem isn't mounted")?;
            (mountpoint, fs.fsid.clone(), fs.used)
        };
        if self
            .btrfs
            .scrub_status(&fsid)
            .is_some_and(|s| !s.finished() && !s.canceled())
            && sqlx::query_scalar!(
                "SELECT COUNT(*) FROM scrubs WHERE filesystem_id = ? AND status = 'running'",
                fs_id
            )
            .fetch_one(&self.pool)
            .await
            .unwrap_or_default()
                > 0
        {
            return Err(
                "a scrub of this filesystem is running (started by something else)".to_owned(),
            );
        }
        let ts = now();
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
        .map_err(|e| e.to_string())?;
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
        tracing::info!(%fsid, mountpoint = %mountpoint.display(), origin, "Scrub started");
        self.spawn_scrub(fs_id, id, mountpoint, fsid, Start::New);
        self.notify();
        Ok(())
    }

    fn spawn_scrub(
        self: &Arc<Self>,
        fs_id: i64,
        scrub_id: i64,
        mountpoint: PathBuf,
        fsid: String,
        how: Start,
    ) {
        self.runtime().scrubs.insert(fs_id, scrub_id);
        let app = Arc::clone(self);
        tokio::spawn(async move {
            app.scrub(fs_id, scrub_id, &mountpoint, &fsid, how).await;
            app.runtime().scrubs.remove(&fs_id);
            app.notify();
        });
    }

    /// Stores how far the scrub got, from btrfs' status file.
    async fn scrub_progress(&self, scrub_id: i64, fsid: &str, since: Option<i64>) {
        // The status file still holds the previous scrub until btrfs-progs writes the new one.
        if let Some(status) = self.btrfs.scrub_status(fsid)
            && since.is_none_or(|since| status.started() >= since - 5)
        {
            let (errors, per_device) = scrub_errors(&status);
            let _ = update_scrub(
                &self.pool,
                scrub_id,
                "running",
                None,
                status.bytes_done(),
                &errors,
                &per_device,
                None,
            )
            .await;
            self.notify();
        }
    }

    async fn scrub(&self, fs_id: i64, scrub_id: i64, mountpoint: &Path, fsid: &str, how: Start) {
        let started = now();
        if how != Start::New {
            let message = if how == Start::Resume { "Resumed" } else { "" };
            let _ = sqlx::query!(
                "UPDATE scrubs SET status = 'running', message = ? WHERE id = ?",
                message,
                scrub_id
            )
            .execute(&self.pool)
            .await;
        }
        let since = (how == Start::New).then_some(started);
        let mut how = how;
        if how == Start::Adopt {
            // Still running from before the agent restarted: btrfs-progs outlived it. Followed by its status file.
            loop {
                tokio::time::sleep(SCRUB_POLL).await;
                match self.btrfs.scrub_status(fsid) {
                    Some(s) if !s.finished() && !s.canceled() => {
                        self.scrub_progress(scrub_id, fsid, None).await;
                    }
                    // Canceled after all: it was stopping with the agent.
                    Some(s) if s.canceled() && !s.finished() && self.config.scrub.resume => {
                        tracing::info!(fsid, "Resuming the scrub that stopped with the agent");
                        let _ = sqlx::query!(
                            "UPDATE scrubs SET message = 'Resumed' WHERE id = ?",
                            scrub_id
                        )
                        .execute(&self.pool)
                        .await;
                        how = Start::Resume;
                        break;
                    }
                    _ => break,
                }
            }
        }
        let (exit, stderr) = if how == Start::Adopt {
            (None, None)
        } else {
            let mut child = match self.btrfs.scrub(mountpoint, how == Start::Resume) {
                Ok(child) => child,
                Err(e) => {
                    let _ = sqlx::query!(
                        "UPDATE scrubs SET status = 'failed', finished_at = ?, message = ? WHERE id = ?",
                        started,
                        e,
                        scrub_id
                    )
                    .execute(&self.pool)
                    .await;
                    return;
                }
            };
            let stderr = child.stderr.take();
            let exit = loop {
                tokio::select! {
                    exit = child.wait() => break exit,
                    () = tokio::time::sleep(SCRUB_POLL) => self.scrub_progress(scrub_id, fsid, since).await,
                }
            };
            (Some(exit), stderr)
        };
        self.finish_scrub(fs_id, scrub_id, fsid, exit, stderr).await;
    }

    /// Stores how a scrub ended, from btrfs' status file and the exit of `btrfs scrub`.
    async fn finish_scrub(
        &self,
        fs_id: i64,
        scrub_id: i64,
        fsid: &str,
        exit: Option<std::io::Result<std::process::ExitStatus>>,
        mut stderr: Option<tokio::process::ChildStderr>,
    ) {
        let mut message = String::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = tokio::io::AsyncReadExt::read_to_string(stderr, &mut message).await;
        }
        let message = message.trim().to_owned();
        let ts = now();
        let status = self.btrfs.scrub_status(fsid);
        let (state, level) = match (&exit, &status) {
            (_, Some(s)) if s.finished() && s.sum(|d| d.uncorrectable_errors) > 0 => {
                ("finished", Level::Failing)
            }
            (_, Some(s))
                if s.finished()
                    && s.sum(|d| d.csum_errors + d.read_errors + d.verify_errors) > 0 =>
            {
                ("finished", Level::Warning)
            }
            (_, Some(s)) if s.finished() => ("finished", Level::Ok),
            (_, Some(s)) if s.canceled() => ("canceled", Level::Notice),
            _ => ("failed", Level::Warning),
        };
        let (errors, per_device) = status.as_ref().map_or_default(scrub_errors);
        let bytes_done = status
            .as_ref()
            .map_or_default(btrfs::ScrubStatus::bytes_done);
        let note = if state == "failed" {
            let code = match exit {
                Some(Ok(e)) => e.to_string(),
                Some(Err(e)) => e.to_string(),
                None => "btrfs' status file no longer shows it".to_owned(),
            };
            Some(if message.is_empty() { code } else { message })
        } else {
            None
        };
        let _ = update_scrub(
            &self.pool,
            scrub_id,
            state,
            Some(ts),
            bytes_done,
            &errors,
            &per_device,
            note.as_deref(),
        )
        .await;
        let text = match state {
            "finished" if errors.total() == 0 => "Scrub finished: no errors".to_owned(),
            "finished" => format!(
                "Scrub finished: {} errors, {} corrected, {} uncorrectable",
                errors.total(),
                errors.corrected_errors,
                errors.uncorrectable_errors
            ),
            "canceled" => "Scrub canceled".to_owned(),
            _ => format!("Scrub failed: {}", note.unwrap_or_default()),
        };
        let _ = db::event(&self.pool, ts, None, Some(fs_id), "scrub", level, &text).await;
        tracing::info!(fsid, state, errors = errors.total(), "Scrub over");
    }

    pub async fn cancel_scrub(self: &Arc<Self>, fs_id: i64) -> Result<(), String> {
        let mountpoint = self
            .runtime()
            .filesystems
            .get(&fs_id)
            .and_then(|f| f.mountpoint.clone())
            .ok_or("the filesystem isn't mounted")?;
        self.btrfs.cancel(&mountpoint).await
    }

    async fn schedule_loop(self: Arc<Self>) {
        // Let the first readings come in first.
        tokio::time::sleep(Duration::from_mins(1)).await;
        loop {
            if let Err(e) = self.run_schedule().await {
                tracing::error!(error = %e, "The schedule failed");
            }
            tokio::time::sleep(Duration::from_mins(1)).await;
        }
    }

    /// Starts one due task, if one may start now.
    async fn run_schedule(self: &Arc<Self>) -> Result<(), String> {
        let plan = crate::ui::plan(self).await.map_err(|e| e.message)?;
        let ts = now();
        for task in plan {
            if task.running || task.waiting.is_some() || task.next > ts {
                continue;
            }
            let id = task.device_id.or(task.filesystem_id).unwrap_or_default();
            let result = match task.task.as_str() {
                "scrub" => self.start_scrub(id, "schedule").await,
                kind => match TestKind::parse(kind) {
                    Some(kind) => self.start_test(id, kind, "schedule").await,
                    None => continue,
                },
            };
            if let Err(e) = result {
                tracing::warn!(task = task.task, subject = task.subject, error = %e, "A scheduled task didn't start");
                self.runtime().failed.insert((task.task.clone(), id), ts);
                let message = format!("Scheduled {} didn't start: {e}", task.task);
                let (device, fs) = (task.device_id, task.filesystem_id);
                let _ = db::event(
                    &self.pool,
                    ts,
                    device,
                    fs,
                    "schedule",
                    Level::Notice,
                    &message,
                )
                .await;
            }
            // One at a time: the next waits a minute, and for this one to show as running.
            return Ok(());
        }
        Ok(())
    }

    pub fn recently_failed(&self, task: &str, id: i64, ts: i64) -> bool {
        self.runtime()
            .failed
            .get(&(task.to_owned(), id))
            .is_some_and(|at| ts - at < RETRY)
    }
}

/// The error counters of a scrub, summed and by devid.
pub fn scrub_errors(
    status: &btrfs::ScrubStatus,
) -> (
    crate::api::ScrubErrors,
    BTreeMap<String, crate::api::ScrubErrors>,
) {
    let of = |d: &btrfs::DeviceScrub| crate::api::ScrubErrors {
        read_errors: d.read_errors,
        csum_errors: d.csum_errors,
        verify_errors: d.verify_errors,
        super_errors: d.super_errors,
        uncorrectable_errors: d.uncorrectable_errors,
        corrected_errors: d.corrected_errors,
    };
    let per_device: BTreeMap<String, crate::api::ScrubErrors> = status
        .devices
        .iter()
        .map(|(devid, d)| (devid.to_string(), of(d)))
        .collect();
    let mut total = crate::api::ScrubErrors::default();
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
    errors: &crate::api::ScrubErrors,
    per_device: &BTreeMap<String, crate::api::ScrubErrors>,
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

/// The first moment at or after `ts` within `hours`, local time.
pub fn next_in(hours: Hours, ts: i64) -> i64 {
    if hours.any() {
        return ts;
    }
    let Ok(at) = jiff::Timestamp::from_second(ts) else {
        return ts;
    };
    let zoned = at.to_zoned_datetime(jiff::tz::TimeZone::system());
    let hour = u8::try_from(zoned.hour()).unwrap_or_default();
    if hours.contains(hour) {
        return ts;
    }
    // The next start of the window: today or tomorrow, at `start`:00.
    let Ok(today) = zoned
        .date()
        .at(i8::try_from(hours.start).unwrap_or_default(), 0, 0, 0)
        .to_zoned_datetime(zoned.time_zone().clone())
    else {
        return ts;
    };
    let start = if today.timestamp() > at {
        today
    } else {
        today
            .checked_add(jiff::Span::new().days(1))
            .unwrap_or(today)
    };
    start.timestamp().as_second()
}

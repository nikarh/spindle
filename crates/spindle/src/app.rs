//! Spindle's state: it reads disks through the agent on an interval, keeps self-tests and long passes in step with
//! what the disks say, and tells the UI when something changed. Scrubs are in [`crate::scrub`], the schedule in
//! [`crate::schedule`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::SqlitePool;
use tokio::sync::{Notify, watch};

use crate::agent::{Agent, Filesystem, Power};
use crate::config::Config;
use crate::db::{self, now};
use crate::health::Level;
use crate::notify::{self, Notifier};
use crate::smart::{self, Report, State, TestKind};

/// How often a disk running a self-test is read, for its progress.
/// How often a running self-test's progress is read (only that, not the whole report).
const PROGRESS_POLL: Duration = Duration::from_secs(5);
/// How often whether the disks spin is asked: one call to the agent, which answers it with an ioctl per hard disk (no
/// smartctl, nothing the disk counts as activity), so a disk shows asleep or awake within seconds of it changing.
const POWER_POLL: Duration = Duration::from_secs(10);
/// How long the agent may be out of reach before a notification says so: longer than it takes to restart.
const AGENT_GRACE: i64 = 120;
/// How often whether the agent is reached is checked, for notifications.
const AGENT_CHECK: Duration = Duration::from_secs(15);
/// A test in a disk's log that nothing saw running is notified when it ended at most this many power-on hours ago.
const RECENT_LOG_HOURS: i64 = 2;
/// How long a task that failed to start, or a scrub that ended early, waits before the schedule tries it again.
pub const RETRY: i64 = 6 * 3600;

#[derive(Debug, Clone, Default)]
pub struct Disk {
    pub id: Option<i64>,
    /// `ok`, `standby` or `error`.
    pub state: String,
    pub error: Option<String>,
    /// The last time it was tried, awake or not.
    pub last_read: Option<i64>,
    /// The last time it was read in full (it was awake).
    pub last_ok: Option<i64>,
    pub power_on_hours: Option<i64>,
    pub testing: bool,
    pub tests: TestSupport,
    /// Logical sectors.
    pub sectors: i64,
    /// The agent tells whether it spins: while it sleeps it isn't probed with smartctl.
    pub power: bool,
}

/// Which self-tests a disk runs, and how long it says they take.
#[derive(Debug, Clone, Default)]
pub struct TestSupport {
    pub supported: bool,
    /// Selective self-tests (ranges of sectors) work: long passes go in slices.
    pub selective: bool,
    /// The conveyance self-test is supported.
    pub conveyance: bool,
    /// Minutes.
    pub short_minutes: Option<i64>,
    pub long_minutes: Option<i64>,
    pub conveyance_minutes: Option<i64>,
}

impl TestSupport {
    fn of(test: &smart::SelfTest) -> Self {
        Self {
            supported: test.supported,
            selective: test.selective,
            conveyance: test.conveyance,
            short_minutes: test.short_minutes,
            long_minutes: test.long_minutes,
            conveyance_minutes: test.conveyance_minutes,
        }
    }
}

/// A scrub Spindle runs (or follows) and what it was asked to do with it.
#[derive(Debug, Clone)]
pub struct Watched {
    pub origin: String,
    /// Asked to stop: `Some("schedule")`/`Some("user")` to pause, `Some("cancel")` for good.
    pub stop: Option<&'static str>,
}

#[derive(Debug, Default)]
pub struct Runtime {
    /// By kernel name.
    pub disks: BTreeMap<String, Disk>,
    /// Filesystems found, by their row id.
    pub filesystems: BTreeMap<i64, Filesystem>,
    /// Scrubs Spindle runs now, by filesystem id.
    pub scrubs: HashMap<i64, Watched>,
    /// Disks whose scheduled test was stopped at the end of its hours, until the test is over.
    pub stopping: HashSet<i64>,
    /// When a scheduled task last failed to start: (task, id) → time.
    pub failed: HashMap<(String, i64), i64>,
    /// Events of disks' values (rises, thresholds) since their last notification, by disk.
    pub rises: HashMap<i64, Vec<String>>,
}

pub struct App {
    pub config: Config,
    pub pool: SqlitePool,
    pub agent: Agent,
    pub runtime: Mutex<Runtime>,
    pub notifier: Notifier,
    changed: watch::Sender<u64>,
    wake: Notify,
    /// Reads the disks that are due now, rather than at the next probe.
    probe: Notify,
}

/// A self-test's kind, for events: `Extended self-test`, `Extended self-test segment`.
pub fn test_name(kind: &str) -> String {
    match kind {
        "short" => "Short self-test".to_owned(),
        "long" => "Extended self-test".to_owned(),
        "conveyance" => "Conveyance self-test".to_owned(),
        "selective" => "Extended self-test segment".to_owned(),
        _ => "Self-test".to_owned(),
    }
}

/// The host's name as `SPINDLE_HOST` gives it, if it does: it overrides the agent's.
fn host_override() -> Option<String> {
    std::env::var("SPINDLE_HOST")
        .ok()
        .map(|h| h.trim().to_owned())
        .filter(|h| !h.is_empty())
}

/// The host's name until the agent says it: `SPINDLE_HOST`, else this machine's (a container's is its id).
pub fn hostname() -> String {
    host_override()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map_or_default(|h| h.trim().to_owned())
}

impl App {
    pub fn new(config: Config, pool: SqlitePool, notify: Option<notify::Settings>) -> Arc<Self> {
        let notifier = Notifier::start(notify, &hostname());
        Self::with_notifier(config, pool, notifier)
    }

    pub fn with_notifier(config: Config, pool: SqlitePool, notifier: Notifier) -> Arc<Self> {
        Arc::new(Self {
            agent: Agent::new(config.agent.clone()),
            config,
            pool,
            runtime: Mutex::default(),
            notifier,
            changed: watch::Sender::new(0),
            wake: Notify::new(),
            probe: Notify::new(),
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

    /// Reads every disk soon, rather than when each is due.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Runs until the process ends: readings, the schedule, and the scrubs left from before.
    pub async fn run(self: &Arc<Self>) {
        self.recover_scrubs().await;
        let poll = Arc::clone(self);
        tokio::spawn(async move { poll.poll_loop().await });
        let schedule = Arc::clone(self);
        tokio::spawn(async move { schedule.schedule_loop().await });
        let progress = Arc::clone(self);
        tokio::spawn(async move { progress.progress_loop().await });
        let agent = Arc::clone(self);
        tokio::spawn(async move { agent.agent_loop().await });
        let power = Arc::clone(self);
        tokio::spawn(async move { power.power_loop().await });
    }

    /// Keeps whether each disk sleeps as it is between readings: the agent tells without waking a disk or running
    /// smartctl. A disk that spun down is noted asleep; one that woke is noted awake, and read if it is due.
    async fn power_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(POWER_POLL).await;
            // Without an answer (an agent from before the call, or an error) the probes find sleeping disks, as
            // they do without it.
            let states = match self.agent.power_states().await {
                Ok(states) => states.unwrap_or_default(),
                Err(e) => {
                    tracing::debug!(error = %e, "Asking whether the disks spin failed");
                    BTreeMap::new()
                }
            };
            let (changed, due) = self.note_power(&states, now()).await;
            if due {
                self.probe.notify_one();
            } else if changed {
                self.notify();
            }
        }
    }

    /// Notes the disks' power states: `(changed, due)`, whether a disk's state changed, and whether one that woke is
    /// due a reading.
    async fn note_power(&self, states: &BTreeMap<String, Power>, ts: i64) -> (bool, bool) {
        let interval = crate::schedule::secs(self.config.smart.interval);
        let mut asleep = Vec::new();
        let (mut changed, mut due) = (false, false);
        {
            let mut runtime = self.runtime();
            for (name, disk) in &mut runtime.disks {
                disk.power = states.contains_key(name);
            }
            for (name, power) in states {
                let Some(disk) = runtime.disks.get_mut(name) else {
                    continue;
                };
                // An unreadable disk stays so until it is read.
                match (power, disk.state.as_str()) {
                    (Power::Standby, "ok") => asleep.push((name.clone(), disk.id)),
                    (Power::Active | Power::Idle, "standby") => {
                        // Its last reading stands: it was awake for it.
                        "ok".clone_into(&mut disk.state);
                        changed = true;
                        due |= disk.last_ok.is_none_or(|ok| ts - ok >= interval);
                    }
                    _ => {}
                }
            }
        }
        for (name, id) in asleep {
            self.observe(&name, id, ts, "standby", None).await;
            changed = true;
        }
        (changed, due)
    }

    /// Notifies when the agent has been out of reach for longer than [`AGENT_GRACE`], and when it answers again.
    async fn agent_loop(self: Arc<Self>) {
        // Since when the agent was out of reach, when that was notified.
        let mut notified: Option<i64> = None;
        loop {
            tokio::time::sleep(AGENT_CHECK).await;
            let since = self.agent.status().since;
            match (since, notified) {
                (Some(since), None) if now() - since >= AGENT_GRACE => {
                    // Nothing may have called it since: ask, so that an agent back from a restart isn't taken for
                    // one that is gone.
                    let _ = self.agent.inventory().await;
                    let status = self.agent.status();
                    if let (Some(since), Some(problem)) = (status.since, status.problem) {
                        self.notifier
                            .send(&agent_unreachable(&problem, now() - since));
                        notified = Some(since);
                    }
                }
                (None, Some(since)) => {
                    self.notifier.send(&agent_back(now() - since));
                    notified = None;
                }
                _ => {}
            }
        }
    }

    /// While a self-test runs, reads how far it has got every few seconds; when one ends, reads the disks at once to
    /// record its result.
    async fn progress_loop(self: Arc<Self>) {
        loop {
            tokio::time::sleep(PROGRESS_POLL).await;
            let testing: Vec<(String, i64)> = self
                .runtime()
                .disks
                .iter()
                .filter(|(_, d)| d.testing && d.state == "ok")
                .filter_map(|(name, d)| d.id.map(|id| (name.clone(), id)))
                .collect();
            let (mut changed, mut ended) = (false, false);
            for (name, id) in testing {
                let report = self
                    .agent
                    .read_progress(&name)
                    .await
                    .map_err(String::from)
                    .and_then(|output| smart::parse(&output));
                match report {
                    Ok(report) if report.state == State::Ok => match report.self_test.remaining {
                        Some(remaining) => {
                            changed |= self
                                .note_progress(id, remaining, report.self_test.position)
                                .await;
                        }
                        None => ended = true,
                    },
                    // Asleep or unreadable: the full reading deals with it.
                    Ok(_) => {}
                    Err(e) => {
                        tracing::debug!(name, error = %e, "Reading a self-test's progress failed");
                    }
                }
            }
            if ended {
                self.wake();
            } else if changed {
                self.notify();
            }
        }
    }

    /// Stores how far a disk's running self-test has got. `true` if that changed.
    async fn note_progress(&self, device_id: i64, remaining: i64, position: Option<i64>) -> bool {
        sqlx::query!(
            "UPDATE self_tests SET remaining = ?1, position = COALESCE(?2, position)
             WHERE device_id = ?3 AND status = 'running'
               AND (remaining IS NOT ?1 OR position IS NOT COALESCE(?2, position))",
            remaining,
            position,
            device_id
        )
        .execute(&self.pool)
        .await
        .is_ok_and(|done| done.rows_affected() > 0)
    }

    async fn poll_loop(self: Arc<Self>) {
        let mut all = true;
        loop {
            self.poll(all).await;
            // Not more often while a self-test runs: the progress loop follows it, and the charts keep one pace.
            let probe = self.config.smart.probe.min(self.config.smart.interval);
            all = tokio::select! {
                () = tokio::time::sleep(probe) => false,
                () = self.probe.notified() => false,
                () = self.wake.notified() => true,
            };
        }
    }

    /// Reads the disks that are due (`all`: every disk, now), then the filesystems.
    pub async fn poll(self: &Arc<Self>, all: bool) {
        let inventory = match self.agent.inventory().await {
            Ok(inventory) => {
                self.agent.read_version().await;
                if let Some(host) = &inventory.host
                    && host_override().is_none()
                {
                    self.notifier.set_host(host);
                }
                inventory
            }
            Err(e) => {
                tracing::warn!(error = %e, "Listing the disks failed");
                self.notify();
                return;
            }
        };
        let listed: BTreeMap<String, (i64, Option<String>)> = inventory
            .disks
            .iter()
            .filter(|d| !self.config.smart.exclude.contains(&d.name))
            .map(|d| (d.name.clone(), (d.sectors, d.wwn.clone())))
            .collect();
        self.runtime()
            .disks
            .retain(|name, _| listed.contains_key(name));
        let ts = now();
        for (name, (sectors, wwn)) in &listed {
            let known = self.known(name, wwn.as_deref()).await;
            if let Some(wake) = self.due(name, known, ts, all).await {
                self.read_disk(name, *sectors, known, wake).await;
            }
        }
        self.read_filesystems(inventory.filesystems).await;
        self.notify_health().await;
        self.notify();
    }

    /// Notifies disks whose status got worse (to a warning or failing) since it was last notified, and those whose
    /// values rose (or failed) otherwise. A disk's first status is noted, not notified.
    async fn notify_health(&self) {
        let rises = std::mem::take(&mut self.runtime().rises);
        let devices = match crate::ui::disk_health(self).await {
            Ok(devices) => devices,
            Err(e) => {
                tracing::warn!(
                    error = e.message,
                    "Judging the disks' health for notifications failed"
                );
                return;
            }
        };
        for d in devices {
            // A failed self-test is notified as the test's end, scrubs' errors as the scrub's.
            let findings: Vec<_> = d
                .findings
                .into_iter()
                .filter(|f| !(f.key.is_none() && f.title.ends_with(" self-test failed")))
                .collect();
            let level = crate::health::level(&findings);
            let stored =
                sqlx::query_scalar!("SELECT notified_level FROM devices WHERE id = ?", d.id)
                    .fetch_one(&self.pool)
                    .await
                    .ok()
                    .flatten();
            let before = stored.as_deref().and_then(Level::parse);
            let rose = rises.get(&d.id).map_or(&[][..], Vec::as_slice);
            let disk = notify::disk_name(&d.model, &d.name);
            if let Some(n) = notify::health_change(&disk, d.id, before, level, &findings, rose) {
                self.notifier.send(&n);
            }
            if before != Some(level) {
                let level = level.as_str();
                let _ = sqlx::query!(
                    "UPDATE devices SET notified_level = ? WHERE id = ?",
                    level,
                    d.id
                )
                .execute(&self.pool)
                .await;
            }
        }
    }

    /// The stored disk a kernel name is: as last read, else by the WWN the kernel knows (a disk asleep since the server
    /// started hasn't been read yet).
    async fn known(&self, name: &str, wwn: Option<&str>) -> Option<i64> {
        let known = self.runtime().disks.get(name).and_then(|d| d.id);
        if known.is_some() {
            return known;
        }
        let wwn = wwn?;
        sqlx::query_scalar!(r#"SELECT id AS "id!" FROM devices WHERE ident = ?"#, wwn)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
    }

    /// Whether a disk is read now: `None` not yet, `Some(wake)` yes, and whether to wake it for that.
    ///
    /// A disk is read once its last full reading is `smart.interval` old, checked every `smart.probe` without waking
    /// it, so one that is up between readings is read while it is. One that slept through all of them for
    /// `smart.wake` is woken in `smart.wake_hours`.
    async fn due(&self, name: &str, known: Option<i64>, ts: i64, all: bool) -> Option<bool> {
        let smart = &self.config.smart;
        let interval = crate::schedule::secs(smart.interval);
        let (state, tried, mut last_ok, power) = self.runtime().disks.get(name).map_or_else(
            || (String::new(), None, None, false),
            |d| (d.state.clone(), d.last_read, d.last_ok, d.power),
        );
        if last_ok.is_none()
            && let Some(id) = known
        {
            last_ok = sqlx::query_scalar!(
                "SELECT MAX(ts) FROM observations WHERE device_id = ? AND state = 'ok'",
                id
            )
            .fetch_one(&self.pool)
            .await
            .ok()
            .flatten();
        }
        let wake = known.is_some()
            && smart
                .wake
                .is_some_and(|w| last_ok.is_none_or(|ok| ts - ok >= crate::schedule::secs(w)))
            && crate::schedule::in_hours(
                smart.wake_hours.unwrap_or(self.config.schedule.hours),
                ts,
            );
        if all {
            return Some(wake);
        }
        // An unreadable disk (or one that didn't answer when woken) is tried again at the reading pace, not at every
        // probe.
        if state == "error" && tried.is_some_and(|t| ts - t < interval) {
            return None;
        }
        if wake {
            return Some(true);
        }
        // Asleep, as the agent tells every few seconds: it is read once that finds it awake.
        if state == "standby" && power {
            return None;
        }
        last_ok
            .is_none_or(|ok| ts - ok >= interval)
            .then_some(false)
    }

    async fn read_disk(&self, name: &str, sectors: i64, known: Option<i64>, wake: bool) {
        let ts = now();
        if wake {
            tracing::info!(
                name,
                "Waking a disk that slept through every reading, to read it"
            );
        }
        let result = self
            .agent
            .read_smart(name, wake)
            .await
            .map_err(String::from)
            .and_then(|output| smart::parse(&output));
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
                self.observe(name, known, ts, state, error).await;
                return;
            }
            Err(e) => {
                tracing::warn!(name, error = %e, "Reading a disk failed");
                if known.is_some() {
                    self.observe(name, known, ts, "error", Some(e)).await;
                }
                return;
            }
        };
        if let Err(e) = self.store_report(name, sectors, ts, &report).await {
            tracing::error!(name, error = %e, "Storing a disk's readings failed");
        }
    }

    async fn observe(
        &self,
        name: &str,
        id: Option<i64>,
        ts: i64,
        state: &str,
        error: Option<String>,
    ) {
        if let Some(id) = id {
            // Asleep (or unreadable) again at the next probe: the latest row moves on rather than a row per probe.
            let moved = sqlx::query!(
                "UPDATE observations SET ts = ?1
                 WHERE device_id = ?2 AND state = ?3 AND imported = 0
                   AND ts = (SELECT MAX(ts) FROM observations WHERE device_id = ?2)",
                ts,
                id,
                state
            )
            .execute(&self.pool)
            .await
            .is_ok_and(|done| done.rows_affected() > 0);
            if !moved {
                let _ = sqlx::query!(
                    "INSERT OR REPLACE INTO observations (device_id, ts, state) VALUES (?, ?, ?)",
                    id,
                    ts,
                    state
                )
                .execute(&self.pool)
                .await;
            }
        }
        let mut runtime = self.runtime();
        let disk = runtime.disks.entry(name.to_owned()).or_default();
        disk.id = id;
        state.clone_into(&mut disk.state);
        disk.error = error;
        disk.last_read = Some(ts);
    }

    async fn store_report(
        &self,
        name: &str,
        sectors: i64,
        ts: i64,
        report: &Report,
    ) -> Result<(), sqlx::Error> {
        let existing = sqlx::query_scalar!("SELECT id FROM devices WHERE ident = ?", report.ident)
            .fetch_optional(&self.pool)
            .await?;
        let new = existing.is_none();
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
        if !events.is_empty() {
            tracing::info!(name, events = events.len(), "Values changed");
            self.runtime().rises.entry(id).or_default().extend(events);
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
        let disk = notify::disk_name(&report.model, name);
        let testing = self
            .sync_tests(id, &disk, new, report, ts, power_on_hours)
            .await?;
        let mut runtime = self.runtime();
        let disk = runtime.disks.entry(name.to_owned()).or_default();
        disk.id = Some(id);
        "ok".clone_into(&mut disk.state);
        disk.error = None;
        disk.last_read = Some(ts);
        disk.last_ok = Some(ts);
        disk.power_on_hours = power_on_hours;
        disk.testing = testing;
        disk.tests = TestSupport::of(&report.self_test);
        disk.sectors = sectors;
        if !testing {
            runtime.stopping.remove(&id);
        }
        Ok(())
    }

    /// Brings the self-tests table in line with what the disk says: progress of the running test, results of
    /// finished ones, and tests in its log that something else ran. Returns whether a test runs.
    ///
    /// Only a change of the table is notified: a test that starts running in it, or ends. One taken up again after a
    /// restart is in it already, running. `disk` names the disk in notifications; a `new` disk's log is its past.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the data, step by step"
    )]
    async fn sync_tests(
        &self,
        id: i64,
        disk: &str,
        new: bool,
        report: &Report,
        ts: i64,
        poh: Option<i64>,
    ) -> Result<bool, sqlx::Error> {
        let st = &report.self_test;
        let running = sqlx::query!(
            r#"SELECT id AS "id!", kind, started_at, lifetime_hours, pass_id, first_lba, last_lba, remaining, position
               FROM self_tests WHERE device_id = ? AND status = 'running'"#,
            id
        )
        .fetch_all(&self.pool)
        .await?;
        if let Some(remaining) = st.remaining {
            if running.is_empty() {
                // Something else started it: its kind is in the log's entry of the test in progress.
                let kind = st
                    .log
                    .iter()
                    .find(|e| e.running)
                    .and_then(|e| e.kind)
                    .map_or("unknown", TestKind::as_str);
                sqlx::query!(
                    "INSERT INTO self_tests (device_id, kind, origin, started_at, status, remaining, lifetime_hours)
                     VALUES (?, ?, 'drive', ?, 'running', ?, ?)",
                    id,
                    kind,
                    ts,
                    remaining,
                    poh
                )
                .execute(&self.pool)
                .await?;
                self.notifier
                    .send(&notify::test_started(disk, id, kind, "drive", None));
            }
            for test in &running {
                sqlx::query!(
                    "UPDATE self_tests SET remaining = ?, position = COALESCE(?, position) WHERE id = ?",
                    remaining,
                    st.position,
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
                if kind == "long" && matches!(status, "passed" | "failed") {
                    self.supersede_passes(id, test.started_at, ts).await?;
                }
                let stopped = status == "aborted" && self.runtime().stopping.contains(&id);
                let level = match status {
                    "failed" => Level::Failing,
                    "passed" => Level::Ok,
                    _ if stopped => Level::Ok,
                    _ => Level::Notice,
                };
                let text = if stopped {
                    format!("{} stopped at the end of its hours", test_name(&kind))
                } else {
                    format!("{} {status}: {message}", test_name(&kind))
                };
                db::event(&self.pool, ts, Some(id), None, "test", level, &text).await?;
                let mut pass_note = None;
                if let Some(pass) = test.pass_id {
                    let slice = Slice {
                        first: test.first_lba,
                        last: test.last_lba,
                        remaining: test.remaining,
                        position: test.position,
                    };
                    pass_note = self.advance_pass(id, pass, status, &slice, ts).await?;
                }
                self.notifier.send(&notify::test_finished(&notify::TestEnd {
                    disk,
                    device_id: id,
                    kind: &kind,
                    status: if stopped { "stopped" } else { status },
                    message: &message,
                    secs: Some(ts - test.started_at),
                    failing_lba: lba,
                    note: pass_note.as_deref(),
                }));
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
            // A test that ran between two readings, unseen: notified when it is recent (and not a new disk's past).
            if !new && ago <= RECENT_LOG_HOURS {
                self.notifier.send(&notify::test_finished(&notify::TestEnd {
                    disk,
                    device_id: id,
                    kind,
                    status,
                    message: &entry.status,
                    secs: None,
                    failing_lba: entry.failing_lba,
                    note: Some("Run outside Spindle."),
                }));
            }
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
            if kind == "long" && status != "aborted" {
                self.supersede_passes(id, at, ts).await?;
            }
        }
        Ok(st.remaining.is_some())
    }

    /// Closes a disk's extended pass under way that an extended self-test started after `since` made needless: that
    /// test read the whole disk (or failed doing so), which is what the pass was for.
    async fn supersede_passes(
        &self,
        device_id: i64,
        since: i64,
        ts: i64,
    ) -> Result<(), sqlx::Error> {
        let closed = sqlx::query!(
            "UPDATE long_passes SET status = 'superseded', finished_at = ?
             WHERE device_id = ? AND status = 'running' AND started_at < ?",
            ts,
            device_id,
            since
        )
        .execute(&self.pool)
        .await?
        .rows_affected();
        if closed > 0 {
            db::event(
                &self.pool,
                ts,
                Some(device_id),
                None,
                "test",
                Level::Ok,
                "Extended self-test in segments closed: an extended self-test since read the whole disk",
            )
            .await?;
        }
        Ok(())
    }

    /// Notes how far a long pass got when one of its slices is over, and says so (when the slice passed).
    async fn advance_pass(
        &self,
        device_id: i64,
        pass: i64,
        status: &str,
        slice: &Slice,
        ts: i64,
    ) -> Result<Option<String>, sqlx::Error> {
        let mut note = None;
        match status {
            "passed" => {
                let next = slice.last.unwrap_or_default() + 1;
                let row = sqlx::query!(
                    "UPDATE long_passes SET next_lba = MAX(next_lba, ?) WHERE id = ? RETURNING sectors, next_lba",
                    next,
                    pass
                )
                .fetch_optional(&self.pool)
                .await?;
                if let Some(row) = &row
                    && row.next_lba < row.sectors
                    && row.sectors > 0
                {
                    let percent = i128::from(row.next_lba) * 100 / i128::from(row.sectors);
                    note = Some(format!(
                        "The extended self-test in segments has read {percent}% of the disk."
                    ));
                }
                if let Some(row) = row
                    && row.next_lba >= row.sectors
                {
                    note = Some(
                        "The extended self-test in segments is over: every sector was read without error.".to_owned(),
                    );
                    sqlx::query!(
                        "UPDATE long_passes SET status = 'passed', finished_at = ? WHERE id = ?",
                        ts,
                        pass
                    )
                    .execute(&self.pool)
                    .await?;
                    db::event(
                        &self.pool,
                        ts,
                        Some(device_id),
                        None,
                        "test",
                        Level::Ok,
                        "Extended self-test in segments passed: every sector was read without error",
                    )
                    .await?;
                }
            }
            "failed" => {
                sqlx::query!(
                    "UPDATE long_passes SET status = 'failed', finished_at = ? WHERE id = ?",
                    ts,
                    pass
                )
                .execute(&self.pool)
                .await?;
            }
            // Stopped before its end (from the UI, or at the end of its hours): the next slice starts about where
            // this one got to, a little before it.
            "aborted" => {
                if let Some(next) = slice.resume_at() {
                    sqlx::query!(
                        "UPDATE long_passes SET next_lba = MAX(next_lba, ?) WHERE id = ?",
                        next,
                        pass
                    )
                    .execute(&self.pool)
                    .await?;
                }
            }
            _ => {}
        }
        Ok(note)
    }

    async fn read_filesystems(self: &Arc<Self>, found: Vec<Filesystem>) {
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
        self.runtime().filesystems = present.clone();
        for (id, fs) in &present {
            self.check_external_scrub(*id, fs).await;
        }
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
        let mountpoint = fs.mountpoint.clone().unwrap_or_default();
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
                .errors
                .iter()
                .map(|(name, raw)| smart::Reading {
                    key: format!("btrfs.{name}"),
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
            let events = db::record(&self.pool, device_id, ts, &readings, &mut latest).await?;
            if !events.is_empty() {
                self.runtime()
                    .rises
                    .entry(device_id)
                    .or_default()
                    .extend(events);
            }
        }
        Ok(id)
    }

    /// Starts a self-test now: `range` for a selective one, `pass` the long pass it is a slice of.
    pub async fn start_test(
        self: &Arc<Self>,
        device_id: i64,
        kind: TestKind,
        origin: &str,
        range: Option<(i64, i64)>,
        pass: Option<i64>,
    ) -> Result<(), String> {
        let (name, poh, sectors) = {
            let runtime = self.runtime();
            let (name, disk) = runtime
                .disks
                .iter()
                .find(|(_, d)| d.id == Some(device_id))
                .ok_or("the disk isn't present")?;
            if disk.testing {
                return Err("a self-test is running on this disk".to_owned());
            }
            if kind == TestKind::Conveyance && !disk.tests.conveyance {
                return Err("this disk doesn't run the conveyance self-test".to_owned());
            }
            (name.clone(), disk.power_on_hours, disk.sectors)
        };
        // Not on a disk a scrub reads (a short or conveyance test is short enough).
        if !matches!(kind, TestKind::Short | TestKind::Conveyance)
            && let Some(busy) = self.overlapping(&[device_id]).await
        {
            return Err(busy);
        }
        let wire = match kind {
            TestKind::Short => crate::agent::TestKind::Short,
            TestKind::Long => crate::agent::TestKind::Long,
            TestKind::Conveyance => crate::agent::TestKind::Conveyance,
            TestKind::Selective => crate::agent::TestKind::Selective,
        };
        let answer = self.agent.start_test(&name, wire, range).await?;
        if let Err(e) = smart::check(&answer) {
            // A test started outside Spindle since the disk was last read (smartctl won't abort it): read it now, so
            // it shows.
            self.read_disk(&name, sectors, Some(device_id), false).await;
            let testing = self.runtime().disks.get(&name).is_some_and(|d| d.testing);
            self.notify();
            return Err(if testing {
                "a self-test is already running on this disk, started outside Spindle: it shows now"
                    .to_owned()
            } else {
                e
            });
        }
        let ts = now();
        let kind = kind.as_str();
        let (first, last) = (range.map(|r| r.0), range.map(|r| r.1));
        sqlx::query!(
            "INSERT INTO self_tests (device_id, kind, origin, started_at, status, remaining, lifetime_hours,
                                     first_lba, last_lba, pass_id)
             VALUES (?, ?, ?, ?, 'running', 100, ?, ?, ?, ?)",
            device_id,
            kind,
            origin,
            ts,
            poh,
            first,
            last,
            pass
        )
        .execute(&self.pool)
        .await
        .map_err(|e| e.to_string())?;
        let message = match range {
            Some((first, last)) => {
                format!(
                    "{} of sectors {first}-{last} started ({origin})",
                    test_name(kind)
                )
            }
            None => format!("{} started ({origin})", test_name(kind)),
        };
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
        tracing::info!(device_id, kind, origin, ?range, "Self-test started");
        let disk = self.disk_title(device_id, &name).await;
        self.notifier
            .send(&notify::test_started(&disk, device_id, kind, origin, range));
        self.notify();
        Ok(())
    }

    /// Stops a disk's self-test from the UI (`device.testAbort`). A slice of a long pass pauses the pass: the schedule
    /// leaves it until it is resumed from the UI.
    pub async fn stop_test(self: &Arc<Self>, device_id: i64) -> Result<(), String> {
        let mark = |by: Option<&'static str>| async move {
            sqlx::query!(
                "UPDATE long_passes SET paused_by = ? WHERE device_id = ? AND status = 'running'
                   AND id IN (SELECT pass_id FROM self_tests WHERE device_id = ? AND status = 'running')",
                by,
                device_id,
                device_id
            )
            .execute(&self.pool)
            .await
            .map_err(|e| e.to_string())
        };
        mark(Some("user")).await?;
        let stopped = self.abort_test(device_id).await;
        if stopped.is_err() {
            mark(None).await?;
        }
        stopped
    }

    pub async fn abort_test(self: &Arc<Self>, device_id: i64) -> Result<(), String> {
        let name = self
            .runtime()
            .disks
            .iter()
            .find(|(_, d)| d.id == Some(device_id))
            .map(|(name, _)| name.clone())
            .ok_or("the disk isn't present")?;
        // Where a slice got to, read just before it stops: the next slice of its pass starts there. (The disk is
        // awake: it is testing.)
        self.note_position(device_id, &name).await;
        let answer = self.agent.abort_test(&name).await?;
        smart::check(&answer)?;
        // The next reading records the abort from the disk's log.
        self.wake();
        Ok(())
    }

    /// Records how far the running selective self-test of a disk has read, as the disk says now.
    async fn note_position(&self, device_id: i64, name: &str) {
        let position = match self.agent.read_progress(name).await {
            Ok(output) => smart::parse(&output)
                .ok()
                .and_then(|report| report.self_test.position),
            Err(e) => {
                tracing::warn!(name, error = %e, "Reading where a self-test got to failed");
                None
            }
        };
        if let Some(position) = position {
            let _ = sqlx::query!(
                "UPDATE self_tests SET position = ? WHERE device_id = ? AND status = 'running' AND kind = 'selective'",
                position,
                device_id
            )
            .execute(&self.pool)
            .await;
        }
    }

    /// A disk as notifications name it: its model and kernel name.
    async fn disk_title(&self, device_id: i64, name: &str) -> String {
        let model = sqlx::query_scalar!("SELECT model FROM devices WHERE id = ?", device_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        notify::disk_name(&model, name)
    }

    pub fn recently_failed(&self, task: &str, id: i64, ts: i64) -> bool {
        self.runtime()
            .failed
            .get(&(task.to_owned(), id))
            .is_some_and(|at| ts - at < RETRY)
    }
}

fn agent_unreachable(problem: &crate::api::AgentProblem, for_secs: i64) -> notify::Notification {
    notify::Notification {
        kind: notify::Kind::Error,
        problem: true,
        title: "Spindle can't reach its agent".to_owned(),
        message: format!("For {}: {}", notify::duration(for_secs), problem.hint),
        tag: "electric_plug",
        target: notify::Target::Overview,
    }
}

fn agent_back(after_secs: i64) -> notify::Notification {
    notify::Notification {
        kind: notify::Kind::Recovered,
        problem: false,
        title: "Spindle reaches its agent again".to_owned(),
        message: format!("After {} out of reach.", notify::duration(after_secs)),
        tag: "white_check_mark",
        target: notify::Target::Overview,
    }
}

/// A slice of a long pass (a selective self-test of sectors `first..=last`), and how far the disk last said it had
/// got: the stretch it was reading (`position`), and the share left in whole tens of per cent.
struct Slice {
    first: Option<i64>,
    last: Option<i64>,
    remaining: Option<i64>,
    position: Option<i64>,
}

impl Slice {
    /// Where the pass goes on after the slice was stopped: the stretch the disk was reading when last read (what is
    /// before it was read), or else what it said it had read less one more step of its 10% resolution, so that
    /// rounding never skips a sector. `None` when nothing is known to have been read.
    fn resume_at(&self) -> Option<i64> {
        let (first, last) = (self.first?, self.last?);
        if let Some(position) = self.position.filter(|p| (first + 1..=last).contains(p)) {
            return Some(position);
        }
        let remaining = self.remaining?.clamp(0, 100);
        let done = (100 - remaining - 10).max(0);
        let read = i128::from(last - first + 1) * i128::from(done) / 100;
        (read > 0).then(|| first + i64::try_from(read).unwrap_or(0))
    }
}

#[cfg(test)]
mod slice_tests {
    use super::Slice;

    fn at(remaining: Option<i64>) -> Option<i64> {
        Slice {
            first: Some(1_000),
            last: Some(1_999),
            remaining,
            position: None,
        }
        .resume_at()
    }

    #[test]
    fn resumes_at_the_reported_position() {
        let slice = |position| Slice {
            first: Some(1_000),
            last: Some(1_999),
            remaining: Some(90),
            position,
        };
        assert_eq!(slice(Some(1_486)).resume_at(), Some(1_486));
        // Outside the slice (stale, or nonsense): the percentage decides.
        assert_eq!(slice(Some(5_000)).resume_at(), None);
        assert_eq!(slice(Some(1_000)).resume_at(), None);
    }

    #[test]
    fn resumes_a_step_before_the_reported_progress() {
        // 70% left: at least 30% read; one 10% step back is 20% of the slice's 1000 sectors.
        assert_eq!(at(Some(70)), Some(1_200));
        assert_eq!(at(Some(10)), Some(1_800));
        assert_eq!(at(Some(0)), Some(1_900));
        // Just started, or nothing known: the slice is read again from its start.
        assert_eq!(at(Some(90)), None);
        assert_eq!(at(Some(100)), None);
        assert_eq!(at(None), None);
    }
}

#[cfg(test)]
pub mod notify_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use sqlx::SqlitePool;
    use tokio::sync::mpsc;

    use super::App;
    use crate::agent::Power;
    use crate::config::Config;
    use crate::db::{self, now};
    use crate::notify::{Message, Notifier};
    use crate::smart::{LogEntry, Reading, Report, SelfTest, State, TestKind};

    pub async fn pool(name: &str) -> SqlitePool {
        let dir =
            std::env::temp_dir().join(format!("spindle-{name}-{}-{}", std::process::id(), now()));
        db::open(&dir.join("test.db")).await.unwrap()
    }

    /// Spindle (started again on the same database for each call), with its notifications received here.
    pub fn app(pool: &SqlitePool) -> (Arc<App>, mpsc::Receiver<Message>) {
        let (notifier, messages) = Notifier::channel(crate::notify::tests::settings(), "host");
        let app = App::with_notifier(Config::default(), pool.clone(), notifier);
        (app, messages)
    }

    pub fn drain(messages: &mut mpsc::Receiver<Message>) -> Vec<Message> {
        std::iter::from_fn(|| messages.try_recv().ok()).collect()
    }

    fn entry(kind: TestKind, hours: i64, running: bool, passed: bool) -> LogEntry {
        LogEntry {
            kind: Some(kind),
            description: String::new(),
            passed,
            running,
            aborted: false,
            status: if running {
                "Self-test routine in progress".to_owned()
            } else if passed {
                "Completed without error".to_owned()
            } else {
                "Completed: read failure".to_owned()
            },
            lifetime_hours: hours,
            failing_lba: (!running && !passed).then_some(4242),
        }
    }

    fn report(poh: i64, remaining: Option<i64>, log: Vec<LogEntry>) -> Report {
        Report {
            ident: "wwn-0x5000000000000001".to_owned(),
            protocol: "ata".to_owned(),
            model: "TEST MODEL".to_owned(),
            family: String::new(),
            serial: "TEST0001".to_owned(),
            firmware: String::new(),
            capacity: 1_000_000_000_000,
            rotation: Some(7200),
            state: State::Ok,
            passed: Some(true),
            readings: vec![Reading {
                key: "power_on_hours".to_owned(),
                name: None,
                raw: Some(poh),
                value: Some(100),
                worst: Some(100),
                thresh: Some(0),
                raw_string: Some(poh.to_string()),
                when_failed: None,
            }],
            self_test: SelfTest {
                remaining,
                log,
                supported: true,
                ..SelfTest::default()
            },
            json: "{}".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_disks_power_states_keep_asleep_and_awake_current_between_readings() {
        let pool = pool("power").await;
        let (app, _messages) = app(&pool);
        let ts = now();
        app.store_report("sda", 1000, ts, &report(100, None, Vec::new()))
            .await
            .unwrap();
        let id = app.runtime().disks["sda"].id;
        let state = |app: &Arc<App>| app.runtime().disks["sda"].state.clone();
        let of = |power| BTreeMap::from([("sda".to_owned(), power)]);

        // Spun down after its reading: asleep, and not probed with smartctl while it is.
        assert_eq!(
            app.note_power(&of(Power::Standby), ts + 60).await,
            (true, false)
        );
        assert_eq!(state(&app), "standby");
        assert_eq!(app.due("sda", id, ts + 3600, false).await, None);
        assert_eq!(
            app.note_power(&of(Power::Standby), ts + 120).await,
            (false, false)
        );

        // Awake again before its next reading is due: awake, read when due.
        assert_eq!(
            app.note_power(&of(Power::Idle), ts + 180).await,
            (true, false)
        );
        assert_eq!(state(&app), "ok");
        assert_eq!(
            app.note_power(&of(Power::Active), ts + 240).await,
            (false, false)
        );

        // Awake after sleeping through a reading: read now.
        app.note_power(&of(Power::Standby), ts + 300).await;
        assert_eq!(
            app.note_power(&of(Power::Active), ts + 3600).await,
            (true, true)
        );

        // An agent that doesn't tell: a sleeping disk is probed again.
        app.note_power(&of(Power::Standby), ts + 3660).await;
        app.note_power(&BTreeMap::new(), ts + 3720).await;
        assert_eq!(state(&app), "standby");
        assert_eq!(app.due("sda", id, ts + 3720, false).await, Some(false));

        // An unreadable disk stays so until it is read.
        app.observe("sda", id, ts + 3780, "error", Some("no".to_owned()))
            .await;
        assert_eq!(
            app.note_power(&of(Power::Standby), ts + 3840).await,
            (false, false)
        );
        assert_eq!(state(&app), "error");
    }

    #[tokio::test]
    async fn a_self_test_is_notified_once_as_it_starts_and_ends_across_restarts() {
        let pool = pool("notify-tests").await;
        let old = entry(TestKind::Long, 99, false, true);
        let (app, mut messages) = app(&pool);
        let read = |app: &Arc<App>, poh, remaining, log| {
            let app = Arc::clone(app);
            async move {
                app.store_report("sda", 1000, now(), &report(poh, remaining, log))
                    .await
                    .unwrap();
            }
        };

        // A new disk: its log is its past, recent as it may be.
        read(&app, 100, None, vec![old.clone()]).await;
        assert_eq!(drain(&mut messages), []);

        // A test something else started: once, as it is found, not at every reading.
        let running = vec![entry(TestKind::Short, 100, true, false), old.clone()];
        read(&app, 100, Some(90), running.clone()).await;
        let started = drain(&mut messages);
        assert_eq!(started.len(), 1);
        assert_eq!(
            started[0].title,
            "TEST MODEL (sda): Short self-test started"
        );
        assert_eq!(started[0].message, "Started outside Spindle.");
        assert_eq!(started[0].priority, 2);
        read(&app, 100, Some(50), running.clone()).await;
        assert_eq!(drain(&mut messages), []);

        // Spindle restarts while it runs: taken up again, not started again.
        drop(app);
        let (app, mut messages) = self::app(&pool);
        read(&app, 100, Some(30), running).await;
        assert_eq!(drain(&mut messages), []);

        // It ends: once.
        let done = vec![entry(TestKind::Short, 100, false, true), old.clone()];
        read(&app, 100, None, done.clone()).await;
        let finished = drain(&mut messages);
        assert_eq!(finished.len(), 1);
        assert_eq!(
            finished[0].title,
            "TEST MODEL (sda): Short self-test passed"
        );
        assert!(
            finished[0]
                .message
                .starts_with("Completed without error, after ")
        );
        assert_eq!(finished[0].priority, 3);
        read(&app, 100, None, done.clone()).await;
        drop(app);
        let (app, mut more) = self::app(&pool);
        read(&app, 100, None, done.clone()).await;
        assert_eq!(drain(&mut messages), []);
        assert_eq!(drain(&mut more), []);

        // A test that ran between two readings, unseen, and failed: a problem, once.
        let mut failed = vec![entry(TestKind::Short, 101, false, false)];
        failed.extend(done);
        read(&app, 101, None, failed.clone()).await;
        let unseen = drain(&mut more);
        assert_eq!(unseen.len(), 1);
        assert_eq!(unseen[0].title, "TEST MODEL (sda): Short self-test failed");
        assert_eq!(unseen[0].priority, 4);
        read(&app, 101, None, failed).await;
        assert_eq!(drain(&mut more), []);
    }

    #[tokio::test]
    async fn a_long_test_that_ends_closes_the_long_pass_it_makes_needless() {
        let pool = pool("supersede").await;
        let (app, _messages) = app(&pool);
        let read = |poh, remaining, log| {
            let app = Arc::clone(&app);
            async move {
                app.store_report("sda", 1000, now(), &report(poh, remaining, log))
                    .await
                    .unwrap();
            }
        };
        read(100, None, vec![]).await;
        let device = sqlx::query_scalar!(r#"SELECT id AS "id!" FROM devices"#)
            .fetch_one(&pool)
            .await
            .unwrap();
        let day_ago = now() - 86_400;
        sqlx::query!(
            "INSERT INTO long_passes (device_id, started_at, sectors, next_lba, status) VALUES (?, ?, 1000, 400, 'running')",
            device,
            day_ago
        )
        .execute(&pool)
        .await
        .unwrap();
        let pass_status = || async {
            sqlx::query_scalar!("SELECT status FROM long_passes")
                .fetch_one(&pool)
                .await
                .unwrap()
        };

        // A conveyance test is its own kind, and changes nothing about the pass.
        read(
            101,
            None,
            vec![entry(TestKind::Conveyance, 101, false, true)],
        )
        .await;
        let kinds = sqlx::query_scalar!("SELECT kind FROM self_tests")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(kinds, ["conveyance"]);
        assert_eq!(pass_status().await, "running");

        // A long test started after the pass, which reads the whole disk: the pass is closed once it is over.
        let conveyance = entry(TestKind::Conveyance, 101, false, true);
        read(
            102,
            Some(90),
            vec![entry(TestKind::Long, 102, true, false), conveyance.clone()],
        )
        .await;
        assert_eq!(pass_status().await, "running");
        read(
            110,
            None,
            vec![entry(TestKind::Long, 110, false, true), conveyance],
        )
        .await;
        assert_eq!(pass_status().await, "superseded");
    }

    #[tokio::test]
    async fn a_disk_getting_worse_is_notified_once() {
        let pool = pool("notify-health").await;
        let (app, mut messages) = app(&pool);
        // Readings a minute apart (a second's rows replace each other).
        let clock = Arc::new(std::sync::atomic::AtomicI64::new(now() - 3600));
        let read = |app: &Arc<App>, reallocated: i64, failing: bool| {
            let app = Arc::clone(app);
            let ts = clock.fetch_add(60, std::sync::atomic::Ordering::Relaxed);
            async move {
                let mut report = report(100, None, Vec::new());
                report.readings.push(Reading {
                    key: "ata.5".to_owned(),
                    name: None,
                    raw: Some(reallocated),
                    value: Some(100),
                    worst: Some(100),
                    thresh: Some(10),
                    raw_string: Some(reallocated.to_string()),
                    when_failed: failing.then(|| "now".to_owned()),
                });
                app.store_report("sda", 1000, ts, &report).await.unwrap();
                app.notify_health().await;
            }
        };
        // First seen: its status is noted.
        read(&app, 0, false).await;
        assert_eq!(drain(&mut messages), []);
        // A counter rises: a warning, once.
        read(&app, 8, false).await;
        let sent = drain(&mut messages);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "TEST MODEL (sda): warning");
        assert!(
            sent[0]
                .message
                .starts_with("Reallocated Sectors Count rose from 0 to 8.")
        );
        assert_eq!(sent[0].priority, 4);
        read(&app, 8, false).await;
        assert_eq!(drain(&mut messages), []);
        // It rises again: the disk is in a warning already, the rise is news.
        read(&app, 9, false).await;
        let sent = drain(&mut messages);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "TEST MODEL (sda): values rose");
        // Spindle restarts: nothing new. Then the counter falls below its threshold: failing.
        drop(app);
        let (app, mut messages) = self::app(&pool);
        read(&app, 9, false).await;
        assert_eq!(drain(&mut messages), []);
        read(&app, 9, true).await;
        let sent = drain(&mut messages);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "TEST MODEL (sda): failing");
    }
}

//! What runs now: scrubs and self-tests, for the UI, and which of them may run together. A scrub reads every disk of
//! its filesystem and an extended self-test (or a slice of a long pass) its whole disk: two such jobs on one disk would
//! each take twice as long, so a job isn't started on a disk a long job runs on, however either was started. On
//! different disks they may run together when started from the UI; the schedule starts one long job at a time on
//! the whole host (`crate::schedule`).

use crate::api::{Estimate, Job, JobDisk};
use crate::app::App;

/// Self-test kinds that count as long jobs. `unknown` is one found running that something else started: it may be
/// long, so it is taken for one.
fn long_test(kind: &str) -> bool {
    matches!(kind, "long" | "selective" | "unknown")
}

/// A percentage as the UI shows it (`web/src/lib/format.ts`, `progress`): rounded down to one decimal, without a
/// trailing `.0`: 0.3, 16.4, 10.
fn one_decimal(percent: f64) -> String {
    let tenths = (percent * 10.0).floor() / 10.0;
    if tenths.fract() == 0.0 {
        format!("{tenths:.0}")
    } else {
        format!("{tenths:.1}")
    }
}

fn names(disks: &[&JobDisk]) -> String {
    let names: Vec<&str> = disks.iter().map(|d| d.name.as_str()).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// A running job in words: "sda runs an extended self-test, 42% done", "data is being scrubbed on sda and sdb".
/// `on`: the disks to name (those it shares with the job that asks).
fn describe(job: &Job, on: &[&JobDisk]) -> String {
    let done = job.percent.map_or_else(String::new, |p| {
        let about = if job.estimated { "about " } else { "" };
        format!(", {about}{}% done", one_decimal(p))
    });
    let subject = &job.subject;
    match job.kind.as_str() {
        "scrub" if on.is_empty() => format!("{subject} is being scrubbed{done}"),
        "scrub" => format!("{subject} is being scrubbed on {}{done}", names(on)),
        "long" => format!("{subject} runs an extended self-test{done}"),
        "selective" => format!("{subject} runs a segment of its extended self-test{done}"),
        "pass" => format!("{subject}'s extended self-test in segments is paused{done}"),
        "short" => format!("{subject} runs a short self-test{done}"),
        "conveyance" => format!("{subject} runs a conveyance self-test{done}"),
        _ => format!("{subject} runs a self-test something else started{done}"),
    }
}

/// Why a long job on `disks` (device ids) may not start now: a long job that runs (paused scrubs don't) on one of
/// them.
pub fn overlap(jobs: &[Job], disks: &[i64]) -> Option<String> {
    jobs.iter()
        .filter(|j| j.long && j.paused_by.is_none())
        .find_map(|j| {
            let shared: Vec<&JobDisk> = j.disks.iter().filter(|d| disks.contains(&d.id)).collect();
            (!shared.is_empty()).then(|| describe(j, &shared))
        })
}

impl App {
    /// Every self-test that runs and every scrub that runs or is paused, scrubs first.
    pub async fn jobs(&self) -> Result<Vec<Job>, sqlx::Error> {
        let mut jobs = self.scrub_jobs().await?;
        jobs.extend(self.test_jobs().await?);
        jobs.extend(self.paused_passes().await?);
        Ok(jobs)
    }

    /// Long passes under way with none of their slices running: paused, like a scrub between its hours, and resumed
    /// from the UI with `device.test` (`segments`). Not a long job: they hold back nothing.
    async fn paused_passes(&self) -> Result<Vec<Job>, sqlx::Error> {
        let passes = sqlx::query!(
            r#"SELECT p.device_id, p.started_at, p.sectors, p.next_lba, p.paused_by, d.name, d.capacity FROM long_passes p
               JOIN devices d ON d.id = p.device_id
               WHERE p.status = 'running'
                 AND NOT EXISTS (SELECT 1 FROM self_tests t WHERE t.pass_id = p.id AND t.status = 'running')
               ORDER BY p.started_at"#
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(passes
            .into_iter()
            .map(|p| {
                let sector_bytes = p.capacity / p.sectors.max(1);
                #[allow(clippy::cast_precision_loss, reason = "a percentage")]
                let percent =
                    (p.next_lba as f64 * 100.0 / p.sectors.max(1) as f64).clamp(0.0, 100.0);
                Job {
                    kind: "pass".to_owned(),
                    device_id: Some(p.device_id),
                    filesystem_id: None,
                    disks: vec![JobDisk {
                        id: p.device_id,
                        name: p.name.clone(),
                    }],
                    subject: p.name,
                    origin: "schedule".to_owned(),
                    started_at: p.started_at,
                    paused_by: Some(p.paused_by.unwrap_or_else(|| "schedule".to_owned())),
                    percent: Some(percent),
                    bytes_done: p.next_lba * sector_bytes,
                    bytes_total: p.sectors * sector_bytes,
                    first_lba: None,
                    last_lba: None,
                    asleep: false,
                    read_at: None,
                    long: false,
                    estimated: false,
                    estimate: None,
                }
            })
            .collect())
    }

    async fn scrub_jobs(&self) -> Result<Vec<Job>, sqlx::Error> {
        let mut jobs = Vec::new();
        let scrubs = sqlx::query!(
            r#"SELECT s.filesystem_id, s.origin, s.started_at, s.status, s.paused_by, s.bytes_done, s.bytes_total,
                      f.label, f.fsid, f.members
               FROM scrubs s JOIN filesystems f ON f.id = s.filesystem_id
               WHERE s.status IN ('running', 'paused') ORDER BY s.started_at"#
        )
        .fetch_all(&self.pool)
        .await?;
        for s in scrubs {
            #[allow(clippy::cast_precision_loss, reason = "a percentage")]
            let percent = (s.bytes_total > 0)
                .then(|| (s.bytes_done as f64 * 100.0 / s.bytes_total as f64).clamp(0.0, 100.0));
            jobs.push(Job {
                kind: "scrub".to_owned(),
                device_id: None,
                filesystem_id: Some(s.filesystem_id),
                disks: members_of(&s.members),
                subject: if s.label.is_empty() { s.fsid } else { s.label },
                origin: s.origin,
                started_at: s.started_at,
                paused_by: if s.status == "paused" {
                    Some(s.paused_by.unwrap_or_else(|| "schedule".to_owned()))
                } else {
                    None
                },
                percent,
                bytes_done: s.bytes_done,
                bytes_total: s.bytes_total,
                first_lba: None,
                last_lba: None,
                asleep: false,
                read_at: None,
                long: true,
                estimated: false,
                estimate: None,
            });
        }
        // A scrub Spindle is starting has no row yet.
        let starting: Vec<i64> = self
            .runtime()
            .scrubs
            .keys()
            .filter(|id| !jobs.iter().any(|j| j.filesystem_id == Some(**id)))
            .copied()
            .collect();
        for id in starting {
            let Some(fs) = sqlx::query!(
                "SELECT label, fsid, members FROM filesystems WHERE id = ?",
                id
            )
            .fetch_optional(&self.pool)
            .await?
            else {
                continue;
            };
            jobs.push(Job {
                kind: "scrub".to_owned(),
                device_id: None,
                filesystem_id: Some(id),
                disks: members_of(&fs.members),
                subject: if fs.label.is_empty() {
                    fs.fsid
                } else {
                    fs.label
                },
                origin: String::new(),
                started_at: crate::db::now(),
                paused_by: None,
                percent: None,
                bytes_done: 0,
                bytes_total: 0,
                first_lba: None,
                last_lba: None,
                asleep: false,
                read_at: None,
                long: true,
                estimated: false,
                estimate: None,
            });
        }
        Ok(jobs)
    }

    async fn test_jobs(&self) -> Result<Vec<Job>, sqlx::Error> {
        let mut jobs = Vec::new();
        let tests = sqlx::query!(
            r#"SELECT t.device_id, t.kind, t.origin, t.started_at, t.remaining, t.first_lba, t.last_lba, t.position,
                      d.name, d.capacity, (SELECT p.sectors FROM long_passes p WHERE p.id = t.pass_id) AS "sectors: i64",
                      (SELECT MAX(o.ts) FROM observations o WHERE o.device_id = t.device_id AND o.state = 'ok')
                        AS "read_at: i64"
               FROM self_tests t JOIN devices d ON d.id = t.device_id
               WHERE t.status = 'running' ORDER BY t.started_at"#
        )
        .fetch_all(&self.pool)
        .await?;
        let ts = crate::db::now();
        for t in tests {
            let (asleep, minutes) = {
                let runtime = self.runtime();
                let disk = runtime.disks.values().find(|d| d.id == Some(t.device_id));
                (
                    disk.is_some_and(|d| d.state == "standby"),
                    disk.and_then(|d| match t.kind.as_str() {
                        "short" => d.tests.short_minutes,
                        "long" => d.tests.long_minutes,
                        "conveyance" => d.tests.conveyance_minutes,
                        _ => None,
                    }),
                )
            };
            let progress = Progress::of(
                t.first_lba,
                t.last_lba,
                t.position,
                t.sectors.map(|s| t.capacity / s.max(1)),
            );
            let estimate_of = match (&progress, t.remaining, minutes.filter(|m| *m > 0)) {
                (None, Some(r), Some(m)) => Some(step(r, m)),
                _ => None,
            };
            jobs.push(Job {
                long: long_test(&t.kind),
                kind: t.kind,
                device_id: Some(t.device_id),
                filesystem_id: None,
                disks: vec![JobDisk {
                    id: t.device_id,
                    name: t.name.clone(),
                }],
                subject: t.name,
                origin: t.origin,
                started_at: t.started_at,
                paused_by: None,
                estimated: estimate_of.is_some(),
                estimate: estimate_of,
                // Up to now, not to the last full reading (an hour may pass between them): the progress loop keeps
                // the step the disk reports current.
                percent: progress.as_ref().map(|p| p.percent).or_else(|| {
                    t.remaining
                        .map(|r| estimate(r, ts.max(t.started_at) - t.started_at, minutes))
                }),
                bytes_done: progress.as_ref().map_or(0, |p| p.bytes_done),
                bytes_total: progress.as_ref().map_or(0, |p| p.bytes_total),
                first_lba: t.first_lba,
                last_lba: t.last_lba,
                asleep,
                read_at: t.read_at,
            });
        }
        Ok(jobs)
    }

    /// Why a long job on these disks (device ids) may not start now, if one runs on one of them.
    pub async fn overlapping(&self, disks: &[i64]) -> Option<String> {
        match self.jobs().await {
            Ok(jobs) => overlap(&jobs, disks),
            Err(e) => Some(format!("what runs couldn't be read: {e}")),
        }
    }

    /// The disks (device ids) of a filesystem.
    pub async fn filesystem_disks(&self, fs_id: i64) -> Result<Vec<i64>, sqlx::Error> {
        let members = sqlx::query_scalar!("SELECT members FROM filesystems WHERE id = ?", fs_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(members.map_or_else(Vec::new, |m| {
            members_of(&m).into_iter().map(|d| d.id).collect()
        }))
    }
}

/// How far a self-test that reports its progress only in the disk's steps of ten is, in percent: the share of the
/// time the disk says the test takes that has passed since it started, kept within the step the disk reports (with
/// 90% left, between 0 and 10% done); the step's top when that time isn't known.
fn estimate(remaining: i64, elapsed: i64, minutes: Option<i64>) -> f64 {
    let top = (100 - remaining).clamp(0, 100);
    let bottom = (top - 10).max(0);
    #[allow(clippy::cast_precision_loss, reason = "a percentage")]
    match minutes.filter(|m| *m > 0) {
        Some(m) => {
            (elapsed.max(0) as f64 * 100.0 / (m * 60) as f64).clamp(bottom as f64, top as f64)
        }
        None => top as f64,
    }
}

/// The step of ten a disk reports (with 90% left: 0 to 10% done) and the time it says the test takes.
fn step(remaining: i64, minutes: i64) -> Estimate {
    let top = (100 - remaining).clamp(0, 100);
    #[allow(clippy::cast_precision_loss, reason = "a percentage")]
    Estimate {
        bottom: (top - 10).max(0) as f64,
        top: top as f64,
        seconds: minutes * 60,
    }
}

/// The disks of a filesystem's stored members (JSON), each once (partitions of one disk are one disk).
fn members_of(json: &str) -> Vec<JobDisk> {
    #[derive(serde::Deserialize)]
    struct Stored {
        name: String,
        device_id: Option<i64>,
    }
    let stored: Vec<Stored> = serde_json::from_str(json).unwrap_or_default();
    let mut disks: Vec<JobDisk> = Vec::new();
    for m in stored {
        let Some(id) = m.device_id else { continue };
        if !disks.iter().any(|d| d.id == id) {
            disks.push(JobDisk { id, name: m.name });
        }
    }
    disks
}

/// How far a selective self-test has read its sectors `first..=last`, from the stretch the disk reads now: exact,
/// where the disk's percentage is in tens.
struct Progress {
    percent: f64,
    /// Bytes, when the sector size is known (0 otherwise).
    bytes_done: i64,
    bytes_total: i64,
}

impl Progress {
    fn of(
        first: Option<i64>,
        last: Option<i64>,
        position: Option<i64>,
        sector_bytes: Option<i64>,
    ) -> Option<Self> {
        let (first, last, position) = (first?, last?, position?);
        if !(first..=last).contains(&position) {
            return None;
        }
        let total = last - first + 1;
        let done = position - first;
        let sector = sector_bytes.filter(|b| *b > 0).unwrap_or(0);
        Some(Self {
            #[allow(clippy::cast_precision_loss, reason = "a percentage")]
            percent: (done as f64 * 100.0 / total as f64).clamp(0.0, 100.0),
            bytes_done: done.saturating_mul(sector),
            bytes_total: total.saturating_mul(sector),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(id: i64) -> JobDisk {
        JobDisk {
            id,
            name: format!("sd{}", char::from(b'a' + u8::try_from(id - 1).unwrap())),
        }
    }

    fn job(kind: &str, disks: &[i64]) -> Job {
        let disks: Vec<JobDisk> = disks.iter().copied().map(disk).collect();
        let scrub = kind == "scrub";
        Job {
            kind: kind.to_owned(),
            device_id: (!scrub).then(|| disks[0].id),
            filesystem_id: scrub.then_some(7),
            subject: if scrub {
                "data".to_owned()
            } else {
                disks[0].name.clone()
            },
            disks,
            origin: "manual".to_owned(),
            started_at: 0,
            paused_by: None,
            percent: Some(42.0),
            bytes_done: 0,
            bytes_total: 0,
            first_lba: None,
            last_lba: None,
            asleep: false,
            read_at: None,
            long: scrub || long_test(kind),
            estimated: false,
            estimate: None,
        }
    }

    #[test]
    fn a_test_in_steps_of_ten_is_estimated_within_its_step() {
        // 20 minutes into a test of 100: 20%, which is within the step the disk says (80% left: 10 to 20% done).
        assert!((estimate(80, 20 * 60, Some(100)) - 20.0).abs() < 1e-9);
        // Just started, 90% left: within 0 to 10%, however long the disk thinks it takes.
        assert!((estimate(90, 60, Some(100)) - 1.0).abs() < 1e-9);
        // Slower than the disk said: never past the step it reports.
        assert!((estimate(90, 50 * 60, Some(100)) - 10.0).abs() < 1e-9);
        // Faster: never behind it.
        assert!((estimate(30, 60, Some(100)) - 60.0).abs() < 1e-9);
        // The time isn't known: the step's top, as before.
        assert!((estimate(80, 600, None) - 20.0).abs() < 1e-9);
        assert!((estimate(80, 600, Some(0)) - 20.0).abs() < 1e-9);
        // What the UI moves it on with: the step and the time the disk says.
        let e = step(90, 21);
        assert_eq!((e.bottom, e.top, e.seconds), (0.0, 10.0, 21 * 60));
    }

    #[test]
    fn an_estimate_says_so() {
        let mut test = job("long", &[1]);
        test.estimated = true;
        assert_eq!(
            overlap(&[test], &[1]).as_deref(),
            Some("sda runs an extended self-test, about 42% done")
        );
    }

    #[test]
    fn long_jobs_dont_share_a_disk() {
        // `data` is on sda and sdb; sdc is in no filesystem.
        let scrub = [job("scrub", &[1, 2])];
        assert_eq!(
            overlap(&scrub, &[2]).as_deref(),
            Some("data is being scrubbed on sdb, 42% done")
        );
        // Another scrub of it, or of a filesystem sharing a disk.
        assert_eq!(
            overlap(&scrub, &[1, 2]).as_deref(),
            Some("data is being scrubbed on sda and sdb, 42% done")
        );
        // A long test on a disk outside it may run.
        assert_eq!(overlap(&scrub, &[3]), None);

        // A long test on sda holds back scrubs of `data`, not long tests of other disks.
        let long = [job("long", &[1])];
        assert_eq!(
            overlap(&long, &[1, 2]).as_deref(),
            Some("sda runs an extended self-test, 42% done")
        );
        assert_eq!(overlap(&long, &[3]), None);
        assert!(overlap(&[job("selective", &[1])], &[1, 2]).is_some());
        assert!(overlap(&[job("unknown", &[1])], &[1, 2]).is_some());

        // Short tests and paused scrubs hold back nothing.
        assert_eq!(overlap(&[job("short", &[1])], &[1, 2]), None);
        let mut paused = job("scrub", &[1, 2]);
        paused.paused_by = Some("user".to_owned());
        assert_eq!(overlap(&[paused], &[1]), None);
    }

    #[test]
    fn a_filesystems_disks() {
        let json = r#"[{"devid":1,"name":"sda","device_id":1},{"devid":2,"name":"sdb2","device_id":2},
                       {"devid":3,"name":"sdb3","device_id":2},{"devid":4,"name":"loop0","device_id":null}]"#;
        let ids: Vec<i64> = members_of(json).iter().map(|d| d.id).collect();
        assert_eq!(ids, [1, 2]);
    }
}

#[cfg(test)]
mod progress_tests {
    use super::{Progress, one_decimal};

    #[test]
    fn percentages_to_one_decimal() {
        assert_eq!(one_decimal(0.0), "0");
        assert_eq!(one_decimal(0.34), "0.3");
        assert_eq!(one_decimal(16.49), "16.4");
        assert_eq!(one_decimal(10.0), "10");
        // Never 100 before it is.
        assert_eq!(one_decimal(99.99), "99.9");
        assert_eq!(one_decimal(100.0), "100");
    }

    #[test]
    fn progress_of_a_slice() {
        let p = Progress::of(Some(0), Some(2_447_117_321), Some(1_188_906_416), Some(512)).unwrap();
        assert!((p.percent - 48.583).abs() < 0.001);
        assert_eq!(p.bytes_done, 1_188_906_416 * 512);
        assert_eq!(p.bytes_total, 2_447_117_322 * 512);
        assert!(Progress::of(Some(10), Some(20), Some(30), Some(512)).is_none());
        assert!(Progress::of(Some(10), Some(20), None, Some(512)).is_none());
        assert_eq!(
            Progress::of(Some(10), Some(19), Some(15), None).map(|p| p.bytes_total),
            Some(0)
        );
    }
}

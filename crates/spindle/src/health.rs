//! How a disk is doing, from how its values changed rather than from what they are.
//!
//! An error counter that is high but hasn't moved says little: its history may be one bad cable, long fixed. What
//! counts is a rise: a rise since the disk's baseline (its last acknowledgement, else its first reading) is a warning
//! while it is recent, and a notice once the counter has been still for a while. The disk's own verdicts (its overall
//! SMART check, attributes below the manufacturer's threshold now, failed self-tests) are failures regardless.

use std::collections::BTreeMap;

use serde::Serialize;

#[cfg(test)]
use ts_rs::TS;

use crate::metadata::{self, Kind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Ok,
    Notice,
    Warning,
    Failing,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Notice => "notice",
            Self::Warning => "warning",
            Self::Failing => "failing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Ok, Self::Notice, Self::Warning, Self::Failing]
            .into_iter()
            .find(|l| l.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
pub struct Finding {
    pub level: Level,
    /// The value it is about, when it is about one.
    pub key: Option<String>,
    pub title: String,
    pub detail: String,
    /// When it began (the rise, the failed test).
    pub since: Option<i64>,
}

/// A stored value of one key at one time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Point {
    pub ts: i64,
    pub raw: Option<i64>,
    pub value: Option<i64>,
    pub worst: Option<i64>,
    pub thresh: Option<i64>,
    pub when_failed: Option<String>,
    pub raw_string: Option<String>,
}

impl Point {
    pub fn comparable(&self, key: &str) -> Option<i64> {
        self.raw
            .map(|raw| metadata::comparable(key, raw, self.raw_string.as_deref()))
    }
}

/// Where a 16-bit counter of power-on hours (ATA 9) wraps: about 7.5 years. Some disks count on 16 bits only
/// (Seagate's ST4000VX000, for one), and start again from zero.
pub const HOURS_WRAP: i64 = 65_536;

/// How many times a 16-bit count of power-on hours wrapped, from the disk's rating of it alone. The rating falls
/// with the hours and wraps with them, but its worst stays where it was before: the worst against the rating now
/// says how many hours the disk was on. A point of rating is as many hours as the disk's now, else 876 (10 points
/// a year, Seagate's).
fn wraps_by_rating(raw: i64, value: Option<i64>, worst: Option<i64>) -> i64 {
    let (Some(value), Some(worst)) = (value, worst) else {
        return 0;
    };
    if !(0..HOURS_WRAP).contains(&raw) || worst >= value || value > 100 || worst < 0 {
        return 0;
    }
    let estimate = if value < 100 && raw >= 1000 {
        (100 - worst) * raw / (100 - value)
    } else {
        (100 - worst) * 876
    };
    (estimate - raw + HOURS_WRAP / 2)
        .div_euclid(HOURS_WRAP)
        .max(0)
}

/// Power-on hours (ATA 9) counted on 16 bits, oldest first, made whole where they wrapped: once a stored drop from
/// near the top to near zero, or the disk's rating (see [`wraps_by_rating`]) says so. Raw values over 16 bits are
/// left as they are.
pub fn unwrap_hours(points: &mut [Point]) {
    let mut wraps = 0;
    let mut previous: Option<i64> = None;
    for point in points {
        let Some(raw) = point.raw else { continue };
        if !(0..HOURS_WRAP).contains(&raw) {
            return;
        }
        if previous.is_some_and(|p| p - raw > HOURS_WRAP / 2) {
            wraps += 1;
        }
        wraps = wraps.max(wraps_by_rating(raw, point.value, point.worst));
        previous = Some(raw);
        point.raw = Some(raw + wraps * HOURS_WRAP);
    }
}

/// A finished self-test.
#[derive(Debug, Clone)]
pub struct TestResult {
    pub kind: String,
    pub finished_at: i64,
    pub passed: bool,
    pub aborted: bool,
    pub message: String,
}

/// What a disk's health is judged from.
#[derive(Debug, Default)]
pub struct Input<'a> {
    pub now: i64,
    /// Seconds a rise stays a warning.
    pub recent: i64,
    /// The disk's own overall verdict, from its latest reading.
    pub passed: Option<bool>,
    /// History of every key, oldest first (tracked keys at least; others need only their latest point).
    pub history: BTreeMap<String, Vec<Point>>,
    /// Reported names of keys spindle has no metadata of.
    pub names: BTreeMap<String, String>,
    /// The latest acknowledgement, if any.
    pub acknowledged: Option<i64>,
    /// The latest finished self-test.
    pub last_test: Option<TestResult>,
    pub rotational: bool,
    /// Why the latest reading failed, if it did.
    pub read_error: Option<&'a str>,
    /// Since when the disk hasn't been seen, if it is gone.
    pub missing_since: Option<i64>,
}

/// What a key's history says since the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub baseline: i64,
    pub current: i64,
    /// When it last rose after the baseline.
    pub last_rise: Option<i64>,
    /// When it first rose after the baseline.
    pub first_rise: Option<i64>,
}

/// A key's value at the baseline, its current value and when it rose since.
pub fn change(key: &str, points: &[Point], acknowledged: Option<i64>) -> Option<Change> {
    let first = points.first()?;
    let at_baseline = match acknowledged {
        Some(ts) => points.iter().rev().find(|p| p.ts <= ts).unwrap_or(first),
        None => first,
    };
    let baseline = at_baseline.comparable(key)?;
    let current = points.last()?.comparable(key)?;
    let mut previous = baseline;
    let mut first_rise = None;
    let mut last_rise = None;
    for point in points.iter().filter(|p| p.ts > at_baseline.ts) {
        let Some(value) = point.comparable(key) else {
            continue;
        };
        if value > previous {
            first_rise.get_or_insert(point.ts);
            last_rise = Some(point.ts);
        }
        previous = value;
    }
    Some(Change {
        baseline,
        current,
        last_rise,
        first_rise,
    })
}

fn day(ts: i64) -> String {
    jiff::Timestamp::from_second(ts).map_or_default(|t| t.strftime("%Y-%m-%d").to_string())
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over the data, step by step"
)]
pub fn evaluate(input: &Input) -> Vec<Finding> {
    let mut findings = Vec::new();
    if let Some(since) = input.missing_since {
        // Gone for longer than `recent`: most likely taken out on purpose. Forget it to drop it.
        let (level, more) = if input.now - since > input.recent {
            (Level::Notice, " Forget it if it was taken out.")
        } else {
            (Level::Warning, "")
        };
        findings.push(Finding {
            level,
            key: None,
            title: "Not found".to_owned(),
            detail: format!("The disk hasn't been seen since {}.{more}", day(since)),
            since: Some(since),
        });
    }
    if let Some(error) = input.read_error {
        findings.push(Finding {
            level: Level::Warning,
            key: None,
            title: "Couldn't be read".to_owned(),
            detail: error.to_owned(),
            since: None,
        });
    }
    if input.passed == Some(false) {
        findings.push(Finding {
            level: Level::Failing,
            key: None,
            title: "The disk's own health check fails".to_owned(),
            detail: "SMART overall-health self-assessment: FAILED. The disk itself predicts its failure.".to_owned(),
            since: None,
        });
    }
    if let Some(test) = &input.last_test
        && !test.passed
        && !test.aborted
    {
        let after_ack = input.acknowledged.is_none_or(|ack| test.finished_at > ack);
        findings.push(Finding {
            level: if after_ack {
                Level::Failing
            } else {
                Level::Notice
            },
            key: None,
            title: format!("The last {} self-test failed", test.kind),
            detail: test.message.clone(),
            since: Some(test.finished_at),
        });
    }

    for (key, points) in &input.history {
        let Some(latest) = points.last() else {
            continue;
        };
        let meta = metadata::lookup(key, input.names.get(key).map(String::as_str));
        let airflow = (key == "ata.190").then(|| Airflow::of(latest)).flatten();
        match latest.when_failed.as_deref() {
            Some("now" | "FAILING_NOW") => findings.push(Finding {
                level: Level::Failing,
                key: Some(key.clone()),
                title: airflow.map_or_else(
                    || format!("{} is below the manufacturer's threshold", meta.name),
                    |a| format!("Hotter than the manufacturer's limit: {} °C", a.now),
                ),
                detail: airflow.map_or_else(
                    || "The disk counts this attribute as failing now.".to_owned(),
                    |a| format!("The disk's limit is {} °C.", a.limit),
                ),
                since: None,
            }),
            // History, not the disk's state now: acknowledged, it stays quiet until the disk records a new failure.
            Some(_) => {
                let since = failed_since(points);
                if input.acknowledged.is_none_or(|ack| since > ack) {
                    let (title, detail) = airflow.map_or_else(
                        || {
                            (
                                format!("{} was below the manufacturer's threshold once", meta.name),
                                "The disk records that this attribute failed at some time in the past; it doesn't now."
                                    .to_owned(),
                            )
                        },
                        |a| {
                            (
                                format!("Was hotter than the manufacturer's limit once: {} °C", a.hottest),
                                format!(
                                    "The disk's limit is {} °C, and the hottest it has recorded is {} °C. It is {} °C \
                                     now: this is history, not its state now.",
                                    a.limit, a.hottest, a.now
                                ),
                            )
                        },
                    );
                    findings.push(Finding {
                        level: Level::Notice,
                        key: Some(key.clone()),
                        title,
                        detail,
                        since: Some(since),
                    });
                }
            }
            None => {}
        }
        nvme(key, latest, input, &mut findings);
        temperature(key, latest, input.rotational, &mut findings);
        if !meta.kind.tracked() {
            continue;
        }
        let Some(change) = change(key, points, input.acknowledged) else {
            continue;
        };
        if change.current > change.baseline {
            let recent = change
                .last_rise
                .is_some_and(|ts| input.now - ts < input.recent);
            let what = match meta.kind {
                Kind::Link => {
                    " (cable, connector, controller or power, rather than the disk itself)"
                }
                _ => "",
            };
            let since = match (change.first_rise, change.last_rise) {
                (Some(first), Some(last)) if day(first) == day(last) => {
                    format!(" on {}", day(last))
                }
                (Some(first), Some(last)) => format!(" between {} and {}", day(first), day(last)),
                _ => String::new(),
            };
            let still = if recent {
                String::new()
            } else {
                change.last_rise.map_or_default(|ts| {
                    format!(" No change for {} days.", (input.now - ts) / 86400)
                })
            };
            findings.push(Finding {
                level: if recent {
                    Level::Warning
                } else {
                    Level::Notice
                },
                key: Some(key.clone()),
                title: format!(
                    "{} rose from {} to {}",
                    meta.name, change.baseline, change.current
                ),
                detail: format!("A rise{since}{what}.{still}"),
                since: change.last_rise,
            });
        } else if change.current > 0 && meta.kind == Kind::Media && input.acknowledged.is_none() {
            findings.push(Finding {
                level: Level::Notice,
                key: Some(key.clone()),
                title: format!("{} is {}", meta.name, change.current),
                detail: format!(
                    "It was already {} when Spindle first saw the disk, and hasn't risen since.",
                    change.baseline
                ),
                since: None,
            });
        }
    }
    findings.sort_by_key(|f| std::cmp::Reverse(f.level));
    findings
}

/// Since when an attribute has been recorded as failed in the past: the first reading of the latest run that says so.
/// A reading that says it is failing now ends a run: what comes after is a new failure.
fn failed_since(points: &[Point]) -> i64 {
    points
        .iter()
        .rev()
        .take_while(|p| {
            p.when_failed
                .as_deref()
                .is_some_and(|w| !matches!(w, "now" | "FAILING_NOW"))
        })
        .last()
        .map_or(0, |p| p.ts)
}

fn nvme(key: &str, latest: &Point, input: &Input, findings: &mut Vec<Finding>) {
    let raw = latest.raw.unwrap_or_default();
    match key {
        "nvme.critical_warning" if raw != 0 => findings.push(Finding {
            level: Level::Failing,
            key: Some(key.to_owned()),
            title: "The disk raises a critical warning".to_owned(),
            detail: format!("NVMe critical warning bits: {raw:#04x}."),
            since: None,
        }),
        "nvme.available_spare" => {
            let threshold = input
                .history
                .get("nvme.available_spare_threshold")
                .and_then(|p| p.last())
                .and_then(|p| p.raw);
            if let Some(threshold) = threshold
                && raw < threshold
            {
                findings.push(Finding {
                    level: Level::Failing,
                    key: Some(key.to_owned()),
                    title: "Spare blocks are below the threshold".to_owned(),
                    detail: format!("{raw}% spare left, the disk's threshold is {threshold}%."),
                    since: None,
                });
            }
        }
        "nvme.percentage_used" if raw >= 100 => findings.push(Finding {
            level: Level::Warning,
            key: Some(key.to_owned()),
            title: "Rated endurance used up".to_owned(),
            detail: format!("The disk estimates {raw}% of its write endurance used."),
            since: None,
        }),
        _ => {}
    }
}

/// Airflow temperature (ATA 190) in °C, where the disk follows the usual convention: normalized value = 100 minus the
/// temperature, so the threshold is a maximum and the worst value the hottest it has been.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Airflow {
    now: i64,
    limit: i64,
    hottest: i64,
}

impl Airflow {
    fn of(point: &Point) -> Option<Self> {
        let now = point.comparable("ata.190")?;
        let value = point.value?;
        let thresh = point.thresh.filter(|&t| t > 0)?;
        let worst = point.worst?;
        // Not the convention (the raw temperature, or the temperature minus 50): the figures can't be turned into °C.
        if (value + now - 100).abs() > 1 {
            return None;
        }
        Some(Self {
            now,
            limit: 100 - thresh,
            hottest: 100 - worst,
        })
    }
}

fn temperature(key: &str, latest: &Point, rotational: bool, findings: &mut Vec<Finding>) {
    if key != "temp" {
        return;
    }
    let Some(temp) = latest.raw else { return };
    let limit = if rotational { 60 } else { 70 };
    if temp >= limit {
        findings.push(Finding {
            level: Level::Warning,
            key: Some(key.to_owned()),
            title: format!("Running hot: {temp} °C"),
            detail: format!(
                "Above {limit} °C wears {} faster.",
                if rotational { "disks" } else { "flash" }
            ),
            since: Some(latest.ts),
        });
    }
}

pub fn level(findings: &[Finding]) -> Level {
    findings.iter().map(|f| f.level).max().unwrap_or(Level::Ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 86400;

    fn points(values: &[(i64, i64)]) -> Vec<Point> {
        values
            .iter()
            .map(|&(day, raw)| Point {
                ts: day * DAY,
                raw: Some(raw),
                ..Point::default()
            })
            .collect()
    }

    fn input(key: &str, values: &[(i64, i64)], now_day: i64) -> Input<'static> {
        Input {
            now: now_day * DAY,
            recent: 30 * DAY,
            history: BTreeMap::from([(key.to_owned(), points(values))]),
            rotational: true,
            ..Input::default()
        }
    }

    #[test]
    fn a_disk_long_gone_is_a_notice() {
        let mut i = input("ata.9", &[(0, 1)], 50);
        i.missing_since = Some(40 * DAY);
        assert_eq!(level(&evaluate(&i)), Level::Warning);
        i.missing_since = Some(10 * DAY);
        assert_eq!(level(&evaluate(&i)), Level::Notice);
    }

    #[test]
    fn a_recent_rise_is_a_warning() {
        let findings = evaluate(&input("ata.199", &[(0, 0), (40, 20)], 50));
        assert_eq!(level(&findings), Level::Warning);
        assert!(findings[0].detail.contains("cable"));
    }

    #[test]
    fn an_old_rise_is_a_notice() {
        let findings = evaluate(&input("ata.199", &[(0, 0), (40, 11), (60, 21)], 300));
        assert_eq!(level(&findings), Level::Notice);
        assert!(findings[0].title.contains("from 0 to 21"));
        assert!(findings[0].detail.contains("No change for 240 days"));
    }

    #[test]
    fn acknowledging_resets_the_baseline() {
        let mut i = input("ata.5", &[(0, 0), (40, 8)], 50);
        i.acknowledged = Some(45 * DAY);
        assert_eq!(level(&evaluate(&i)), Level::Ok);
        // A rise after the acknowledgement counts again.
        i.history
            .insert("ata.5".into(), points(&[(0, 0), (40, 8), (48, 9)]));
        let findings = evaluate(&i);
        assert_eq!(level(&findings), Level::Warning);
        assert!(findings[0].title.contains("from 8 to 9"));
    }

    #[test]
    fn media_errors_present_from_the_start_are_a_notice() {
        assert_eq!(
            level(&evaluate(&input("ata.5", &[(0, 8), (40, 8)], 50))),
            Level::Notice
        );
        // Link counters aren't: a cable long replaced.
        assert_eq!(
            level(&evaluate(&input("ata.199", &[(0, 8), (40, 8)], 50))),
            Level::Ok
        );
        // Untracked values never are.
        assert_eq!(
            level(&evaluate(&input("ata.9", &[(0, 1), (40, 900)], 50))),
            Level::Ok
        );
    }

    #[test]
    fn the_disks_own_verdicts_fail() {
        let mut i = input("ata.5", &[(0, 0)], 1);
        i.passed = Some(false);
        assert_eq!(level(&evaluate(&i)), Level::Failing);

        let mut i = input("ata.5", &[(0, 0)], 1);
        i.last_test = Some(TestResult {
            kind: "long".into(),
            finished_at: DAY / 2,
            passed: false,
            aborted: false,
            message: "Completed: read failure".into(),
        });
        assert_eq!(level(&evaluate(&i)), Level::Failing);
        i.acknowledged = Some(DAY);
        assert_eq!(level(&evaluate(&i)), Level::Notice);
    }

    #[test]
    fn threshold_failures() {
        let mut i = input("ata.190", &[(0, 30)], 1);
        if let Some(p) = i.history.get_mut("ata.190").and_then(|p| p.last_mut()) {
            p.when_failed = Some("past".into());
        }
        assert_eq!(level(&evaluate(&i)), Level::Notice);
        if let Some(p) = i.history.get_mut("ata.190").and_then(|p| p.last_mut()) {
            p.when_failed = Some("now".into());
        }
        assert_eq!(level(&evaluate(&i)), Level::Failing);
    }

    #[test]
    fn an_acknowledged_past_failure_stays_quiet() {
        let mut i = input("ata.190", &[(0, 30), (1, 31)], 5);
        let history = i.history.get_mut("ata.190").unwrap();
        history[1].when_failed = Some("past".into());
        assert_eq!(level(&evaluate(&i)), Level::Notice);
        // Acknowledged after the disk first recorded it: quiet.
        i.acknowledged = Some(DAY + 1);
        assert_eq!(level(&evaluate(&i)), Level::Ok);
        // Acknowledged before: it still shows.
        i.acknowledged = Some(DAY - 1);
        assert_eq!(level(&evaluate(&i)), Level::Notice);
        // Failing again after the acknowledgement, then past again: a new failure shows.
        i.acknowledged = Some(DAY + 1);
        let history = i.history.get_mut("ata.190").unwrap();
        history.push(Point {
            ts: 3 * DAY,
            raw: Some(30),
            value: Some(30),
            when_failed: Some("now".into()),
            ..Point::default()
        });
        history.push(Point {
            ts: 4 * DAY,
            raw: Some(30),
            value: Some(60),
            when_failed: Some("past".into()),
            ..Point::default()
        });
        assert_eq!(level(&evaluate(&i)), Level::Notice);
    }

    #[test]
    fn airflow_temperature_in_degrees() {
        // A Seagate disk: 37 °C now (value 63), at worst 59 °C (41), threshold 45 (55 °C).
        let point = Point {
            raw: Some(0x01FA_1A00_0025),
            value: Some(63),
            worst: Some(41),
            thresh: Some(45),
            raw_string: Some("37 (Min/Max 26/49 #506)".into()),
            ..Point::default()
        };
        assert_eq!(
            Airflow::of(&point),
            Some(Airflow {
                now: 37,
                limit: 55,
                hottest: 59
            })
        );
        // The raw temperature as the value: not the convention.
        let plain = Point {
            value: Some(37),
            ..point.clone()
        };
        assert_eq!(Airflow::of(&plain), None);

        let mut history = BTreeMap::new();
        history.insert(
            "ata.190".to_owned(),
            vec![Point {
                ts: DAY,
                when_failed: Some("past".into()),
                ..point
            }],
        );
        let i = Input {
            history,
            ..input("ata.5", &[(0, 0)], 2)
        };
        let finding = evaluate(&i)
            .into_iter()
            .find(|f| f.key.as_deref() == Some("ata.190"))
            .unwrap();
        assert_eq!(
            finding.title,
            "Was hotter than the manufacturer's limit once: 59 °C"
        );
        assert!(finding.detail.starts_with("The disk's limit is 55 °C"));
    }

    fn hours_point(raw: i64, value: i64, worst: i64) -> Point {
        Point {
            ts: raw,
            raw: Some(raw),
            value: Some(value),
            worst: Some(worst),
            thresh: Some(0),
            when_failed: None,
            raw_string: Some(raw.to_string()),
        }
    }

    #[test]
    fn wrapped_power_on_hours_are_made_whole() {
        // A Seagate ST4000VX000 at 78,145 hours: 12,609 on 16 bits, rated 86 for those, worst 11 from before.
        let mut points = vec![hours_point(12_609, 86, 11)];
        unwrap_hours(&mut points);
        assert_eq!(points[0].raw, Some(78_145));
        // Seen wrapping: from the top to near zero, while the rating went back to 100.
        let mut points = vec![
            hours_point(65_000, 26, 26),
            hours_point(65_535, 26, 26),
            hours_point(3, 100, 100),
            hours_point(900, 99, 99),
        ];
        unwrap_hours(&mut points);
        let hours: Vec<_> = points.iter().map(|p| p.raw.unwrap()).collect();
        assert_eq!(hours, [65_000, 65_535, 65_539, 66_436]);
        // Just after a wrap the rating is still 100; its worst says it.
        let mut points = vec![hours_point(40, 100, 26)];
        unwrap_hours(&mut points);
        assert_eq!(points[0].raw, Some(65_576));
    }

    #[test]
    fn power_on_hours_that_did_not_wrap_stay() {
        for (raw, value, worst) in [
            (30_000, 66, 66),
            (12_000, 100, 100),
            (500, 253, 253),
            (8_000, 91, 85),
        ] {
            let mut points = vec![hours_point(raw, value, worst)];
            unwrap_hours(&mut points);
            assert_eq!(points[0].raw, Some(raw));
        }
        // Over 16 bits: a counter that doesn't wrap there.
        let mut points = vec![hours_point(70_000, 20, 10)];
        unwrap_hours(&mut points);
        assert_eq!(points[0].raw, Some(70_000));
    }
}

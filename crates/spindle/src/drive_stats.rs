//! Backblaze's drive statistics: how drives of a model failed, by range of their SMART values, by year of service
//! and by attribute value, aggregated by drive-failure-stats (<https://github.com/nikarh/drive-failure-stats>) and
//! compiled in by the `spindle-drive-stats` crate.
//!
//! A disk is matched to a model by drive-failure-stats' model key ([`model::key`]), and only when it is an ATA disk
//! of the same kind (SSD or not) and capacity. Otherwise the figures are those of all of Backblaze's hard disks or
//! SSDs, which say nothing about the model. The figures inform; they never set a disk's status.

mod decode;
mod model;

use std::collections::BTreeMap;

use crate::api::{
    Backblaze, BackblazeAttribute, BackblazeBefore, BackblazeBucket, BackblazeGroup,
    BackblazeMeasure, BackblazeModel, BackblazeRate, BackblazeSigns, BackblazeSource,
};
use crate::metadata;
use decode::Kind;
pub use spindle_drive_stats::DATA;
use spindle_drive_stats::{Before, Bucket, Buckets, Cell, Data, Group, Model, Signs, Stats};

/// What the figures of a disk are looked up by.
pub struct Disk<'a> {
    pub protocol: &'a str,
    /// smartctl's model name.
    pub model: &'a str,
    pub capacity: i64,
    /// 0 for solid state.
    pub rotation: Option<i64>,
    /// Each ATA attribute's latest raw and normalized value, by number.
    pub attributes: BTreeMap<u8, (Option<i64>, Option<i64>)>,
    /// Every stored raw value of attributes 9 and 240 with its time, imported history included: (time, attribute,
    /// raw).
    pub hours: Vec<(i64, u8, i64)>,
}

/// The two-sided 95% quantile of the normal distribution.
const Z: f64 = 1.959_963_984_540_054;

fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// An annualized failure rate with its 95% interval: exact at no failures, else Byar's approximation of the
/// Poisson interval (within about 1% of the exact one).
#[expect(clippy::cast_precision_loss, reason = "counts far below 2^52")]
fn rate(drives: Option<u64>, drive_days: u64, failures: u64) -> Option<BackblazeRate> {
    if drive_days == 0 {
        return None;
    }
    let years = drive_days as f64 / 365.0;
    let k = failures as f64;
    let low = if failures == 0 {
        0.0
    } else {
        k * (1.0 - 1.0 / (9.0 * k) - Z / (3.0 * k.sqrt())).powi(3)
    };
    let k1 = k + 1.0;
    let high = k1 * (1.0 - 1.0 / (9.0 * k1) + Z / (3.0 * k1.sqrt())).powi(3);
    let high = if failures == 0 {
        -(0.025f64.ln())
    } else {
        high
    };
    Some(BackblazeRate {
        drives: drives.map(int),
        drive_days: int(drive_days),
        failures: int(failures),
        afr: k / years,
        low: low / years,
        high: high / years,
    })
}

fn stats_rate(s: Stats) -> Option<BackblazeRate> {
    rate(Some(s.drives()), s.drive_days(), s.failures())
}

fn bucket_rate(b: &Bucket) -> Option<BackblazeRate> {
    rate(None, b.drive_days.into(), b.failures.into())
}

/// Well above the reference: at least twice its rate, with the 95% interval clear of it.
fn stands_out(rate: Option<&BackblazeRate>, reference: Option<&BackblazeRate>) -> bool {
    match (rate, reference) {
        (Some(r), Some(of)) => r.failures > 0 && r.afr >= 2.0 * of.afr && r.low > of.afr,
        _ => false,
    }
}

fn group(g: Group) -> BackblazeGroup {
    match g {
        Group::Media => BackblazeGroup::Media,
        Group::Interface => BackblazeGroup::Interface,
        Group::Mechanical => BackblazeGroup::Mechanical,
        Group::Usage => BackblazeGroup::Usage,
    }
}

fn signs(s: Signs) -> BackblazeSigns {
    BackblazeSigns {
        media: s.media.into(),
        interface: s.interface.into(),
        mechanical: s.mechanical.into(),
        none: s.none.into(),
    }
}

fn before(b: Before) -> BackblazeBefore {
    BackblazeBefore {
        failures: b.failures.into(),
        no_smart: b.no_smart.into(),
        present: signs(b.present),
        with_history: b.with_history.into(),
        rose: signs(b.rose),
    }
}

/// Terabytes with one decimal, for saying why capacities differ.
#[expect(clippy::cast_precision_loss, reason = "for reading")]
fn terabytes(bytes: u64) -> String {
    format!("{:.1} TB", bytes as f64 / 1e12)
}

/// The model of the disk in the data, or why there is none.
fn matching<'d>(data: &'d Data, disk: &Disk, ssd: bool) -> Result<Model<'d>, String> {
    let key = model::key(disk.model);
    if key.is_empty() {
        return Err("The disk reports no model.".to_owned());
    }
    let Some(m) = data.model(&key) else {
        return Err(format!("Backblaze doesn't run {key}."));
    };
    if m.ssd() != ssd {
        let (theirs, this) = if m.ssd() {
            ("an SSD", "a hard disk")
        } else {
            ("a hard disk", "an SSD")
        };
        return Err(format!(
            "Backblaze's {key} is {theirs}, and this disk is {this}."
        ));
    }
    let capacity = u64::try_from(disk.capacity).unwrap_or_default();
    let theirs = m.capacity_bytes();
    // Within 1%.
    if theirs == 0 || capacity.abs_diff(theirs) > theirs / 100 {
        return Err(format!(
            "Backblaze's {key} holds {}, and this disk {}.",
            terabytes(theirs),
            terabytes(capacity)
        ));
    }
    Ok(m)
}

/// The year the disk went into service: the earliest of its readings' times less their power-on hours, as
/// drive-failure-stats places Backblaze's drives (attribute 9, and 240 on Seagate hard disks).
fn service_year(kind: Kind, hours: &[(i64, u8, i64)]) -> Option<i32> {
    let start = hours
        .iter()
        .filter(|(_, id, _)| *id == 9 || (*id == 240 && kind.seagate_hdd))
        .filter_map(|&(ts, _, raw)| {
            let h = decode::hours(u64::try_from(raw).ok()?)?;
            Some(ts - i64::from(h) * 3600)
        })
        .min()?;
    let t = jiff::Timestamp::from_second(start).ok()?;
    Some(t.to_zoned_datetime(jiff::tz::TimeZone::UTC).year().into())
}

/// The bucket of a value and how drives of the model with values in it failed.
#[expect(clippy::cast_precision_loss, reason = "a share")]
fn bucket(
    buckets: Buckets,
    k: u8,
    (low, high): (i64, i64),
    model: Option<&BackblazeRate>,
) -> BackblazeBucket {
    let total: u64 = buckets.iter().map(|b| u64::from(b.drive_days)).sum();
    let found = buckets.iter().find(|b| b.bucket == k);
    let rate = found.as_ref().and_then(bucket_rate);
    BackblazeBucket {
        low,
        high,
        share: match (found, total) {
            (Some(b), 1..) => f64::from(b.drive_days) / total as f64,
            _ => 0.0,
        },
        stands_out: stands_out(rate.as_ref(), model),
        rate,
    }
}

/// The group of an attribute: the measure's it is decoded into, else what Spindle's metadata says of it.
fn attribute_group(data: &Data, id: u8) -> BackblazeGroup {
    if let Some(m) = data
        .measures
        .iter()
        .find(|m| m.attributes.first() == Some(&id) && m.name != "workload_tb_per_year")
    {
        return group(m.group);
    }
    if id == 240 {
        return BackblazeGroup::Usage;
    }
    match metadata::lookup(&format!("ata.{id}"), None).kind {
        metadata::Kind::Media => BackblazeGroup::Media,
        metadata::Kind::Link => BackblazeGroup::Interface,
        metadata::Kind::Mechanical => BackblazeGroup::Mechanical,
        metadata::Kind::Wear | metadata::Kind::Temperature | metadata::Kind::Info => {
            BackblazeGroup::Usage
        }
    }
}

/// The disk's values in the measures' ranges.
fn measures(
    data: &Data,
    disk: &Disk,
    kind: Kind,
    model: Option<Stats>,
    pool: Stats,
) -> Vec<BackblazeMeasure> {
    let raw = |id: u8| {
        disk.attributes
            .get(&id)
            .and_then(|(raw, _)| *raw)
            .and_then(|r| u64::try_from(r).ok())
    };
    let values = decode::values(data.measures, kind, raw);
    let mut out = Vec::new();
    for (i, (m, value)) in data.measures.iter().zip(values).enumerate() {
        let Some(value) = value else {
            continue;
        };
        let from_model = model.and_then(|s| s.cells(i).map(|c| (c, s)));
        let pooled = from_model.is_none();
        let Some((cells, overall)) = from_model.or_else(|| pool.cells(i).map(|c| (c, pool))) else {
            continue;
        };
        let r = decode::range(m.bounds, value);
        let cell_rate = |cell: Option<Cell>| {
            cell.and_then(|c| {
                rate(
                    Some(c.drives.into()),
                    c.drive_days.into(),
                    c.failures.into(),
                )
            })
        };
        let measured = cell_rate(cells.get(r));
        // Error counts are compared with drives at zero, the rest with all drives.
        let zero = m.group != Group::Usage && m.bounds.get(1) == Some(&1);
        let reference = if zero {
            cell_rate(cells.get(0))
        } else {
            stats_rate(overall)
        };
        out.push(BackblazeMeasure {
            name: m.name.to_owned(),
            group: group(m.group),
            unit: m.unit.to_owned(),
            key: m
                .attributes
                .first()
                .filter(|_| m.name != "workload_tb_per_year")
                .map(|id| format!("ata.{id}")),
            value: value.into(),
            low: m.bounds.get(r).copied().unwrap_or_default().into(),
            high: m.bounds.get(r + 1).map(|b| i64::from(*b) - 1),
            stands_out: stands_out(measured.as_ref(), reference.as_ref()),
            rate: measured,
            reference,
            zero,
            pooled,
        });
    }
    out
}

/// How drives of the model with values like the disk's failed, per attribute.
fn attributes(data: &Data, disk: &Disk, m: Model) -> Vec<BackblazeAttribute> {
    let model_rate = stats_rate(m.stats());
    let mut out = Vec::new();
    for (&id, &(raw, value)) in &disk.attributes {
        let Some(a) = m.attribute(id) else {
            continue;
        };
        // Decoded as the model's values were, and bucketed as they were.
        let decoding = a.decoding();
        let scale = data.scale(decoding);
        let raw = raw
            .and_then(|r| u64::try_from(r).ok())
            .and_then(|r| decode::apply(decoding, r))
            .map(|v| {
                let k = decode::bucket(scale, v);
                let (low, high) = decode::bucket_bounds(scale, k);
                bucket(a.raw(), k, (int(low), int(high)), model_rate.as_ref())
            });
        let normalized = value.and_then(|v| u64::try_from(v).ok()).map(|v| {
            let k = u8::try_from((v / 10).min(25)).unwrap_or(25);
            let low = i64::from(k) * 10;
            let high = if k == 25 { 253 } else { low + 9 };
            bucket(a.normalized(), k, (low, high), model_rate.as_ref())
        });
        out.push(BackblazeAttribute {
            key: format!("ata.{id}"),
            group: attribute_group(data, id),
            decoding: decoding.name().to_owned(),
            stands_out: raw.as_ref().is_some_and(|b| b.stands_out)
                || normalized.as_ref().is_some_and(|b| b.stands_out),
            raw,
            normalized,
        });
    }
    out
}

/// Backblaze's figures for a disk; `None` for anything but an ATA disk (Backblaze runs no NVMe drives).
pub fn assess(data: &Data, disk: &Disk) -> Option<Backblaze> {
    if disk.protocol != "ata" {
        return None;
    }
    let ssd = match disk.rotation {
        Some(0) => true,
        Some(_) => false,
        None => model::ssd(disk.model),
    };
    let kind = Kind {
        seagate_hdd: model::seagate_hdd(&model::key(disk.model)),
        ssd,
    };
    let pool = if ssd { data.ssd() } else { data.hdd() };
    let matched = matching(data, disk, ssd);
    let m = matched.as_ref().ok().copied();
    let year = service_year(kind, &disk.hours);
    let cohort = m.zip(year).and_then(|(m, year)| {
        let c = m
            .cohorts()
            .iter()
            .find(|c| c.year != 0 && i32::from(c.year) == year)?;
        rate(
            Some(c.drives.into()),
            c.drive_days.into(),
            c.failures.into(),
        )
    });
    Some(Backblaze {
        model: m.and_then(|m| {
            Some(BackblazeModel {
                key: m.key().to_owned(),
                names: m.names().map(str::to_owned).collect(),
                capacity: int(m.capacity_bytes()),
                rate: stats_rate(m.stats())?,
                first_day: m.first_day(),
                last_day: m.last_day(),
            })
        }),
        pool: if ssd { "ssd" } else { "hdd" }.to_owned(),
        unmatched: matched.err(),
        service_year: year,
        cohort,
        measures: measures(data, disk, kind, m.map(Model::stats), pool),
        before_failure: before(m.map_or(pool, Model::stats).before_failure()),
        before_failure_pooled: m.is_none(),
        attributes: m.map_or_default(|m| attributes(data, disk, m)),
        source: BackblazeSource {
            name: data.source.name.to_owned(),
            url: data.source.url.to_owned(),
            attribution: data.source.attribution.to_owned(),
            terms: data.source.terms.to_owned(),
            first_day: data.source.first_day.to_owned(),
            last_day: data.source.last_day.to_owned(),
            tag: data.tag.to_owned(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up figures (`spindle-drive-stats`' `fixture.json`).
    use spindle_drive_stats::FIXTURE as DATA;

    /// 2026-01-01T00:00:00Z.
    const NOW: i64 = 1_767_225_600;

    fn disk(model: &str, capacity: i64, pending: i64) -> Disk<'_> {
        Disk {
            protocol: "ata",
            model,
            capacity,
            rotation: Some(7200),
            attributes: [
                (197, (Some(pending), Some(100))),
                (9, (Some(30_000), Some(70))),
                (199, (Some(0), Some(200))),
                // 28 °C, lowest 20, highest 45.
                (194, (Some(0x002D_0014_001C), Some(28))),
            ]
            .into_iter()
            .collect(),
            // Read a year ago with 21,000 hours, now with 30,000: in service since 2022 (as of the earliest).
            hours: vec![(NOW - 365 * 86400, 9, 21_000), (NOW, 9, 30_000)],
        }
    }

    #[test]
    fn rates_and_intervals() {
        let r = rate(None, 365_000, 10).unwrap();
        assert!((r.afr - 0.01).abs() < 1e-12);
        // The exact Poisson interval of 10 is 4.795 to 18.390.
        assert!((r.low * 1000.0 - 4.795).abs() < 0.02, "{}", r.low);
        assert!((r.high * 1000.0 - 18.39).abs() < 0.05, "{}", r.high);
        let none = rate(None, 365_000, 0).unwrap();
        assert!(none.low == 0.0 && (none.high * 1000.0 - 3.689).abs() < 0.001);
        assert_eq!(rate(None, 0, 0), None);
    }

    #[test]
    fn a_matching_disk() {
        let bb = assess(&DATA, &disk("TOSHIBA MG08ACA16TE", 16_000_900_661_248, 3)).unwrap();
        let model = bb.model.as_ref().unwrap();
        assert_eq!(model.key, "MG08ACA16TE");
        assert!((model.rate.afr - 0.01).abs() < 1e-12);
        assert_eq!(bb.unmatched, None);
        assert_eq!(bb.service_year, Some(2022));
        assert_eq!(bb.cohort.as_ref().unwrap().failures, 10);
        assert!(!bb.before_failure_pooled);
        assert_eq!(bb.before_failure.present.media, 5);

        let pending = bb
            .measures
            .iter()
            .find(|m| m.name == "pending_sectors")
            .unwrap();
        assert_eq!((pending.value, pending.low, pending.high), (3, 1, Some(7)));
        assert!(pending.zero && !pending.pooled && pending.stands_out);
        assert_eq!(pending.rate.as_ref().unwrap().drive_days, 36_500);
        assert_eq!(pending.reference.as_ref().unwrap().drive_days, 3_600_000);
        assert_eq!(pending.key.as_deref(), Some("ata.197"));
        // 30,000 hours: the last range, compared with every drive of the model.
        let hours = bb
            .measures
            .iter()
            .find(|m| m.name == "power_on_hours")
            .unwrap();
        assert_eq!((hours.low, hours.high), (17532, None));
        // Old drives of it fail more: it stands out, as age (usage), not as a sign of a failure mode.
        assert!(!hours.zero && hours.stands_out && hours.group == BackblazeGroup::Usage);
        assert_eq!(hours.reference.as_ref().unwrap().drive_days, 3_650_000);
        // The model has no CRC figures: all hard disks'.
        let crc = bb.measures.iter().find(|m| m.name == "crc_errors").unwrap();
        assert!(crc.pooled && !crc.stands_out);

        // Raw 3 is in bucket 2 (2-3), which the model's failed drives were over-represented in.
        let a = bb.attributes.iter().find(|a| a.key == "ata.197").unwrap();
        let raw = a.raw.as_ref().unwrap();
        assert_eq!((raw.low, raw.high), (2, 3));
        assert!(raw.stands_out && a.stands_out);
        assert_eq!(a.group, BackblazeGroup::Media);
        assert_eq!(a.normalized.as_ref().unwrap().low, 100);
        assert_eq!(a.decoding, "low32");
        // A packed temperature is decoded, and bucketed by °C: 28, not a bucket of 193 billion.
        let t = bb.attributes.iter().find(|a| a.key == "ata.194").unwrap();
        assert_eq!(t.decoding, "celsius");
        let raw = t.raw.as_ref().unwrap();
        assert_eq!((raw.low, raw.high), (28, 28));
        assert_eq!(raw.rate.as_ref().unwrap().drive_days, 2_000_000);
        assert!((raw.share - 2.0 / 3.65).abs() < 1e-12);
        // Attributes the model has no figures of are left out.
        assert_eq!(bb.attributes.len(), 2);
    }

    #[test]
    fn a_disk_backblaze_does_not_run() {
        // Another capacity: not the model.
        let bb = assess(&DATA, &disk("TOSHIBA MG08ACA16TE", 8_001_563_222_016, 0)).unwrap();
        assert!(bb.model.is_none() && bb.attributes.is_empty() && bb.cohort.is_none());
        assert_eq!(
            bb.unmatched.as_deref(),
            Some("Backblaze's MG08ACA16TE holds 16.0 TB, and this disk 8.0 TB.")
        );
        assert!(bb.before_failure_pooled);
        assert_eq!(bb.pool, "hdd");
        // Only what the pool has figures of.
        assert_eq!(bb.measures.len(), 1);
        assert!(bb.measures[0].pooled);

        let bb = assess(&DATA, &disk("ST16000NE000-2WX103", 16_000_900_661_248, 0)).unwrap();
        assert_eq!(
            bb.unmatched.as_deref(),
            Some("Backblaze doesn't run ST16000NE000.")
        );

        let mut ssd = disk("TOSHIBA MG08ACA16TE", 16_000_900_661_248, 0);
        ssd.rotation = Some(0);
        let bb = assess(&DATA, &ssd).unwrap();
        assert_eq!(bb.pool, "ssd");
        assert!(
            bb.unmatched
                .unwrap()
                .contains("is a hard disk, and this disk is an SSD")
        );
    }

    #[test]
    fn nothing_for_nvme() {
        let mut nvme = disk("TOSHIBA MG08ACA16TE", 16_000_900_661_248, 0);
        nvme.protocol = "nvme";
        assert!(assess(&DATA, &nvme).is_none());
    }

    #[test]
    fn service_years() {
        let seagate = Kind {
            seagate_hdd: true,
            ssd: false,
        };
        // Attribute 9 restarted from zero: head-flying hours (240) place it.
        let hours = [(NOW, 9, 100), (NOW, 240, 3 * 8766)];
        assert_eq!(service_year(seagate, &hours), Some(2023));
        assert_eq!(service_year(Kind::default(), &hours), Some(2025));
        assert_eq!(service_year(Kind::default(), &[]), None);
    }

    /// The fixtures' Toshiba is in the real data.
    #[test]
    fn the_embedded_data() {
        let m = super::DATA.model("MG08ACA16TE").unwrap();
        assert_eq!(m.capacity_bytes(), 16_000_900_661_248);
        let keys: Vec<&str> = super::DATA.models().map(Model::key).collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]) && keys.len() > 100);
        assert!(super::DATA.tag.starts_with("data-"));
    }

    /// A disk of the fixtures (`tests/fixtures/smartctl`), as the server reads it, with power-on hours read a year
    /// before too.
    fn fixture(name: &str) -> (String, Disk<'static>) {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/smartctl")
            .join(name);
        let report = crate::smart::parse(&std::fs::read_to_string(path).unwrap()).unwrap();
        let attributes: BTreeMap<u8, (Option<i64>, Option<i64>)> = report
            .readings
            .iter()
            .filter_map(|r| Some((r.key.strip_prefix("ata.")?.parse().ok()?, (r.raw, r.value))))
            .collect();
        let hours = [9, 240]
            .into_iter()
            .filter_map(|id| Some((id, attributes.get(&id)?.0?)))
            .flat_map(|(id, raw)| [(NOW - 365 * 86400, id, raw - 8766), (NOW, id, raw)])
            .collect();
        let disk = Disk {
            protocol: report.protocol.leak(),
            model: report.model.leak(),
            capacity: report.capacity,
            rotation: report.rotation,
            attributes,
            hours,
        };
        (name.to_owned(), disk)
    }

    /// A made-up disk of a model, with the same raw value `raw` (and normalized value `value`) in every attribute.
    fn made_up(
        model: &'static str,
        capacity: i64,
        rotation: i64,
        raw: i64,
        value: i64,
    ) -> (String, Disk<'static>) {
        let ids = [
            1, 3, 4, 5, 7, 9, 10, 12, 22, 183, 184, 187, 188, 189, 190, 191, 192, 193, 194, 195,
            196, 197, 198, 199, 200, 220, 222, 223, 224, 226, 240, 241, 242,
        ];
        let disk = Disk {
            protocol: "ata",
            model,
            capacity,
            rotation: Some(rotation),
            attributes: ids
                .into_iter()
                .map(|id| (id, (Some(raw), Some(value))))
                .collect(),
            hours: vec![
                (NOW - 365 * 86400, 9, 20_000),
                (NOW, 9, 28_766),
                (NOW, 240, 30_000),
            ],
        };
        (format!("{model} {raw} {value}"), disk)
    }

    /// The figures the server answers for the fixtures' disks and made-up disks of a few models, as `snapshot.jsonl`
    /// has them: the same numbers to the last bit, however the data is stored. The snapshot belongs to the release
    /// it was taken from (its first line); `SPINDLE_SNAPSHOT=1` writes it anew, for another release.
    #[test]
    fn the_embedded_figures() {
        let disks = [
            fixture("hdd-toshiba.json"),
            fixture("hdd.json"),
            fixture("hdd-crc.json"),
            fixture("hdd-errlog.json"),
            fixture("ssd.json"),
            made_up("ST12000NM0008-2H3101", 12_000_138_625_024, 7200, 0, 100),
            made_up("ST12000NM0008-2H3101", 12_000_138_625_024, 7200, 300, 30),
            made_up(
                "WDC WUH721816ALE6L4",
                16_000_900_661_248,
                7200,
                0x0005_0000_0007,
                200,
            ),
            made_up("CT250MX500SSD1", 250_059_350_016, 0, 12, 90),
        ];
        let mut out = format!("{}\n", super::DATA.tag);
        for (name, disk) in &disks {
            let figures = assess(&super::DATA, disk);
            out.push_str(&serde_json::to_string(&(name, figures)).unwrap());
            out.push('\n');
        }
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/drive_stats/snapshot.jsonl");
        if std::env::var_os("SPINDLE_SNAPSHOT").is_some() {
            std::fs::write(&path, &out).unwrap();
            return;
        }
        let want = std::fs::read_to_string(&path).unwrap();
        if want.lines().next() != Some(super::DATA.tag) {
            // Taken from another release.
            return;
        }
        for (got, want) in out.lines().zip(want.lines()) {
            assert_eq!(got, want);
        }
        assert_eq!(out.lines().count(), want.lines().count());
    }
}

//! A disk's SMART values decoded into drive-failure-stats' measures, exactly as drive-failure-stats decodes
//! Backblaze's (its `src/measures.rs` and `src/day.rs`, and the measures table of its README): a value is looked up in
//! the ranges only after the same decoding. Keep it in step with drive-failure-stats, tests included.
//!
//! This is separate from [`crate::metadata::comparable`], which decodes values for Spindle's own history and
//! health, and stays as it is.

use spindle_drive_stats::{Decoding, Measure, Scale};

/// What decoding depends on besides the raw value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kind {
    /// A Seagate hard disk (`ST` and a digit).
    pub seagate_hdd: bool,
    pub ssd: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decode {
    /// The low 32 bits: a plain count (some vendors put other things in the upper bytes).
    Count,
    /// Read and seek error rates. Seagate: errors in bits 32-47, operations below. Others (WD, HGST, Toshiba)
    /// pack 16-bit fields: the count is the low 16 bits.
    Rate,
    /// The low 16 bits: WD and HGST pack other 16-bit fields above the count (spin retries).
    Low16,
    /// Command timeouts: Seagate and WD pack three 16-bit counters, of which the lowest is the count.
    PackedTimeouts,
    /// Power-on hours, low 32 bits; more than 25 years means another unit (minutes) and is dropped. Seagate hard
    /// disks: see [`seagate_power_on_hours`].
    Hours,
    /// The low byte, °C; outside 1-99 is dropped.
    Celsius,
    /// A percentage in the low 16 bits (WD and HGST repeat it above); above 100 is dropped.
    Percent,
    /// 512-byte sectors in the low 48 bits, as whole terabytes. Hard disks only: SSDs count in units of their own.
    Terabytes,
    /// Computed from other measures (see [`workload`]).
    Derived,
}

const HOURS_A_YEAR: u32 = 8766;

/// How a measure is decoded, by its name in the data. `None`: a measure this code doesn't know, which is left out.
fn decoding(name: &str) -> Option<Decode> {
    Some(match name {
        "reallocated_sectors"
        | "reallocation_events"
        | "pending_sectors"
        | "uncorrectable_sectors"
        | "reported_uncorrectable"
        | "end_to_end_errors"
        | "high_fly_writes"
        | "crc_errors"
        | "load_cycles"
        | "start_stops"
        | "power_cycles"
        | "power_off_retracts" => Decode::Count,
        "read_errors" | "seek_errors" => Decode::Rate,
        "spin_retries" => Decode::Low16,
        "helium_percent" => Decode::Percent,
        "command_timeouts" => Decode::PackedTimeouts,
        "power_on_hours" => Decode::Hours,
        "temperature" => Decode::Celsius,
        "written_tb" | "read_tb" => Decode::Terabytes,
        "workload_tb_per_year" => Decode::Derived,
        _ => return None,
    })
}

/// The largest value [`Scale::Linear`] holds: every decoding bucketed linearly stops at 100.
const LINEAR_MAX: u64 = 100;

/// An attribute's raw value decoded, or `None` when it doesn't make a value (drive-failure-stats'
/// `Decoding::apply`).
pub fn apply(decoding: Decoding, raw: u64) -> Option<u64> {
    let low32 = raw & 0xFFFF_FFFF;
    match decoding {
        Decoding::Raw => Some(raw),
        Decoding::Low16 => Some(raw & 0xFFFF),
        Decoding::SeagateErrors => Some((raw >> 32) & 0xFFFF),
        Decoding::Timeouts if raw > 0xFFFF && raw >> 48 == 0 => Some(raw & 0xFFFF),
        Decoding::Low32 | Decoding::Timeouts => Some(low32),
        Decoding::Hours => (low32 <= u64::from(25 * HOURS_A_YEAR)).then_some(low32),
        Decoding::Celsius => Some(raw & 0xFF).filter(|t| (1..=99).contains(t)),
        Decoding::Percent => Some(raw & 0xFFFF).filter(|&p| p <= 100),
        Decoding::Terabytes => Some((raw & 0xFFFF_FFFF_FFFF) * 512 / 1_000_000_000_000),
    }
}

/// The bucket of a decoded value (drive-failure-stats' `Decoding::bucket`).
pub fn bucket(scale: Scale, value: u64) -> u8 {
    match scale {
        Scale::Log2 => u8::try_from(value.bit_width()).unwrap_or(u8::MAX),
        Scale::Linear => u8::try_from(value.min(LINEAR_MAX)).unwrap_or(u8::MAX),
    }
}

/// The values of a bucket: `(low, high)`.
pub fn bucket_bounds(scale: Scale, k: u8) -> (u64, u64) {
    match scale {
        Scale::Linear => (k.into(), k.into()),
        Scale::Log2 if k == 0 => (0, 0),
        Scale::Log2 => (
            1u64.checked_shl(u32::from(k - 1)).unwrap_or(u64::MAX),
            1u64.checked_shl(u32::from(k)).map_or(u64::MAX, |v| v - 1),
        ),
    }
}

impl Decode {
    /// The decoding a measure applies for a kind of drive; `None` when it has no value for it.
    const fn decoding(self, kind: Kind) -> Option<Decoding> {
        match self {
            Self::Count => Some(Decoding::Low32),
            Self::Rate if kind.seagate_hdd => Some(Decoding::SeagateErrors),
            Self::Rate | Self::Low16 => Some(Decoding::Low16),
            Self::PackedTimeouts => Some(Decoding::Timeouts),
            Self::Hours => Some(Decoding::Hours),
            Self::Celsius => Some(Decoding::Celsius),
            Self::Percent => Some(Decoding::Percent),
            Self::Terabytes if !kind.ssd => Some(Decoding::Terabytes),
            Self::Terabytes | Self::Derived => None,
        }
    }
}

/// A measure's value from its first attribute's raw value.
fn decode(decode: Decode, raw: u64, kind: Kind) -> Option<u32> {
    let value = apply(decode.decoding(kind)?, raw)?;
    // drive-failure-stats keeps u32::MAX for "none": the largest value is one less.
    Some(u32::try_from(value).unwrap_or(u32::MAX).min(u32::MAX - 1))
}

/// A Seagate hard disk's power-on hours: the larger of attribute 9 (decoded) and its head-flying hours (240, raw),
/// since 9 restarts from zero on some firmware.
pub fn seagate_power_on_hours(hours: Option<u32>, head_flying_raw: u64) -> Option<u32> {
    let flying = decode(Decode::Hours, head_flying_raw, Kind::default());
    match (hours, flying) {
        (Some(h), Some(f)) => Some(h.max(f)),
        (h, f) => h.or(f),
    }
}

/// Terabytes written and read a year, from at least half a year of power-on hours.
pub fn workload(written: Option<u32>, read: Option<u32>, hours: Option<u32>) -> Option<u32> {
    let (written, read, hours) = (written?, read?, hours?);
    if hours < HOURS_A_YEAR / 2 {
        return None;
    }
    let tb = u64::from(written) + u64::from(read);
    Some(u32::try_from(tb * u64::from(HOURS_A_YEAR) / u64::from(hours)).unwrap_or(u32::MAX - 1))
}

/// Power-on hours from a raw value of attribute 9 or 240.
pub fn hours(raw: u64) -> Option<u32> {
    decode(Decode::Hours, raw, Kind::default())
}

/// A disk's power-on hours as the `power_on_hours` measure has them, from the raw values of attributes 9 and 240.
pub fn power_on_hours(kind: Kind, nine: Option<u64>, head_flying: Option<u64>) -> Option<u32> {
    let hours = nine.and_then(|raw| decode(Decode::Hours, raw, kind));
    match head_flying {
        Some(flying) if kind.seagate_hdd => seagate_power_on_hours(hours, flying),
        _ => hours,
    }
}

/// Every measure's value for a disk (as [`spindle_drive_stats::Data::measures`]), from its ATA attributes' raw values.
pub fn values(
    measures: &[Measure],
    kind: Kind,
    raw: impl Fn(u8) -> Option<u64>,
) -> Vec<Option<u32>> {
    let mut values: Vec<Option<u32>> = measures
        .iter()
        .map(|m| {
            let decoding = decoding(m.name)?;
            let attribute = *m.attributes.first()?;
            decode(decoding, raw(attribute)?, kind)
        })
        .collect();
    let get = |values: &[Option<u32>], name: &str| {
        measures
            .iter()
            .position(|m| m.name == name)
            .and_then(|i| values.get(i).copied().flatten())
    };
    if let Some(i) = measures.iter().position(|m| m.name == "power_on_hours")
        && let Some(slot) = values.get_mut(i)
    {
        *slot = power_on_hours(kind, raw(9), raw(240));
    }
    let workload = workload(
        get(&values, "written_tb"),
        get(&values, "read_tb"),
        get(&values, "power_on_hours"),
    );
    if let Some(i) = measures
        .iter()
        .position(|m| m.name == "workload_tb_per_year")
        && let Some(slot) = values.get_mut(i)
    {
        *slot = workload;
    }
    values
}

/// The range a value is in.
pub fn range(bounds: &[u32], value: u32) -> usize {
    bounds.partition_point(|&b| b <= value).saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_name(name: &str) -> Decode {
        decoding(name).unwrap()
    }

    const SEAGATE: Kind = Kind {
        seagate_hdd: true,
        ssd: false,
    };
    const OTHER: Kind = Kind {
        seagate_hdd: false,
        ssd: false,
    };
    const SSD: Kind = Kind {
        seagate_hdd: false,
        ssd: true,
    };

    #[test]
    fn decodes() {
        let d = |name: &str, raw: u64, kind: Kind| decode(by_name(name), raw, kind);
        // Seagate's read error rate: 3 errors in 200 million operations; elsewhere a plain count.
        let raw = (3 << 32) | 0x0beb_c200;
        assert_eq!(d("read_errors", raw, SEAGATE), Some(3));
        assert_eq!(d("read_errors", 12, OTHER), Some(12));
        // WD and HGST: 16-bit fields.
        assert_eq!(d("read_errors", 0x0033_0017, OTHER), Some(0x17));
        assert_eq!(d("seek_errors", 0x0008_0000, OTHER), Some(0));
        assert_eq!(d("spin_retries", 0x0001_0005_0001, OTHER), Some(1));
        // Three packed command-timeout counters (3 3 3).
        assert_eq!(d("command_timeouts", 12_885_098_499, SEAGATE), Some(3));
        assert_eq!(d("command_timeouts", 7, OTHER), Some(7));
        assert_eq!(d("temperature", 0x0014_0032_0024, OTHER), Some(36));
        assert_eq!(d("temperature", 0, OTHER), None);
        assert_eq!(d("power_on_hours", 53_007, SEAGATE), Some(53_007));
        assert_eq!(d("power_on_hours", 3_000_000, OTHER), None);
        assert_eq!(d("reallocated_sectors", (1 << 40) | 5, OTHER), Some(5));
        // Helium: WD writes 100 twice (0x640064).
        assert_eq!(d("helium_percent", 0x0064_0064, OTHER), Some(100));
        assert_eq!(d("helium_percent", 0x0061, OTHER), Some(97));
        assert_eq!(d("helium_percent", 0x0123, OTHER), None);
        // 160 billion sectors are 82 TB; SSDs count otherwise.
        assert_eq!(d("written_tb", 160_475_805_144, SEAGATE), Some(82));
        assert_eq!(d("written_tb", 160_475_805_144, SSD), None);
        assert_eq!(d("workload_tb_per_year", 1, OTHER), None);
    }

    /// drive-failure-stats' `measures::tests::attribute_decodings`, for the decodings the data names.
    #[test]
    fn attribute_decodings() {
        let bucket = |d: Decoding, raw: u64| {
            let scale = match d {
                Decoding::Celsius | Decoding::Percent => Scale::Linear,
                _ => Scale::Log2,
            };
            apply(d, raw).map(|v| super::bucket(scale, v))
        };
        // Packed temperatures: current 28 °C, lowest 20, highest 45; by °C.
        assert_eq!(apply(Decoding::Celsius, 0x002D_0014_001C), Some(28));
        assert_eq!(bucket(Decoding::Celsius, 0x002D_0014_001C), Some(28));
        assert_eq!(bucket(Decoding::Celsius, 0x002D_0014_0000), None);
        // Seagate's read and seek error rates: the errors in bits 32-47, bucketed in powers of two.
        assert_eq!(
            apply(Decoding::SeagateErrors, (3 << 32) | 0x0beb_c200),
            Some(3)
        );
        assert_eq!(
            bucket(Decoding::SeagateErrors, (3 << 32) | 0x0beb_c200),
            Some(2)
        );
        assert_eq!(bucket(Decoding::SeagateErrors, 0x0beb_c200), Some(0));
        // WD and HGST: 16-bit fields.
        assert_eq!(apply(Decoding::Low16, 0x0033_0017), Some(0x17));
        // Command timeouts: three packed counters (WD, Seagate), else a plain count.
        assert_eq!(
            apply(Decoding::Timeouts, (2 << 32) | (1 << 16) | 3),
            Some(3)
        );
        assert_eq!(apply(Decoding::Timeouts, 12_885_098_499), Some(3));
        assert_eq!(apply(Decoding::Timeouts, 7), Some(7));
        assert_eq!(apply(Decoding::Timeouts, (1 << 48) | 5), Some(5));
        // Hours: none above 25 years; Seagate's 240 packs more above the low 32 bits.
        assert_eq!(bucket(Decoding::Hours, 3_000_000), None);
        assert_eq!(bucket(Decoding::Hours, 0x8F7D_0000_1D4E), Some(13));
        // Helium, terabytes.
        assert_eq!(bucket(Decoding::Percent, 0x0064_0064), Some(100));
        assert_eq!(apply(Decoding::Percent, 0x0123), None);
        assert_eq!(apply(Decoding::Terabytes, 160_475_805_144), Some(82));
        assert_eq!(apply(Decoding::Low32, (1 << 40) | 5), Some(5));
        // Without a rule, the raw value passes through unchanged.
        assert_eq!(apply(Decoding::Raw, u64::MAX), Some(u64::MAX));
        assert_eq!(bucket(Decoding::Raw, 1 << 40), Some(41));
        // The measures decode their first attribute the same way.
        for kind in [SEAGATE, OTHER, SSD] {
            for name in [
                "reallocated_sectors",
                "read_errors",
                "spin_retries",
                "helium_percent",
                "command_timeouts",
                "power_on_hours",
                "temperature",
                "written_tb",
            ] {
                let d = by_name(name).decoding(kind);
                for raw in [
                    0,
                    28,
                    0x002D_0014_001C,
                    (3 << 32) | 5,
                    12_885_098_499,
                    3_000_000,
                ] {
                    let measure = decode(by_name(name), raw, kind);
                    let attribute = d.and_then(|d| apply(d, raw));
                    assert_eq!(attribute, measure.map(u64::from), "{name} {raw}");
                }
            }
        }
    }

    #[test]
    fn buckets() {
        assert_eq!(bucket_bounds(Scale::Log2, 0), (0, 0));
        assert_eq!(bucket_bounds(Scale::Log2, 1), (1, 1));
        assert_eq!(bucket_bounds(Scale::Log2, 3), (4, 7));
        assert_eq!(bucket_bounds(Scale::Log2, 64), (1 << 63, u64::MAX));
        assert_eq!(bucket_bounds(Scale::Linear, 28), (28, 28));
        assert_eq!(bucket(Scale::Log2, 0), 0);
        assert_eq!(bucket(Scale::Log2, 7), 3);
        assert_eq!(bucket(Scale::Log2, u64::MAX), 64);
        assert_eq!(bucket(Scale::Linear, 28), 28);
    }

    #[test]
    fn derived() {
        assert_eq!(seagate_power_on_hours(Some(2739), 80_774), Some(80_774));
        assert_eq!(seagate_power_on_hours(Some(5000), 4990), Some(5000));
        assert_eq!(seagate_power_on_hours(None, 4990), Some(4990));
        assert_eq!(seagate_power_on_hours(Some(5000), 1 << 40), Some(5000));
        // 100 TB written and 200 read in two years.
        assert_eq!(
            workload(Some(100), Some(200), Some(2 * HOURS_A_YEAR)),
            Some(150)
        );
        assert_eq!(workload(Some(100), Some(200), Some(100)), None);
        assert_eq!(workload(Some(100), None, Some(2 * HOURS_A_YEAR)), None);
    }

    #[test]
    fn ranges() {
        let counts = [0, 1, 8, 64, 512];
        assert_eq!(range(&counts, 0), 0);
        assert_eq!(range(&counts, 1), 1);
        assert_eq!(range(&counts, 7), 1);
        assert_eq!(range(&counts, 8), 2);
        assert_eq!(range(&counts, 100_000), 4);
        let years: Vec<u32> = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10]
            .iter()
            .map(|y| y * HOURS_A_YEAR)
            .collect();
        assert_eq!(range(&years, 9000), 1);
    }

    /// drive-failure-stats' `day::tests::reads_a_day`, as a disk reporting the same raw values.
    #[test]
    fn a_disk_as_a_day_row() {
        let measures = super::super::DATA.measures;
        let value = |values: &[Option<u32>], name: &str| {
            values[measures.iter().position(|m| m.name == name).unwrap()]
        };
        let seagate = |id: u8| match id {
            1 => Some(858_993_459_200),
            5 => Some(0),
            9 => Some(2739),
            188 => Some(12_885_098_499),
            194 => Some(36),
            240 => Some(80_774),
            241 => Some(160_475_805_144),
            242 => Some(700_226_741_606),
            _ => None,
        };
        let a = values(measures, SEAGATE, seagate);
        assert_eq!(value(&a, "read_errors"), Some(200));
        assert_eq!(value(&a, "command_timeouts"), Some(3));
        assert_eq!(value(&a, "pending_sectors"), None);
        assert_eq!(value(&a, "temperature"), Some(36));
        // Attribute 9 restarted: the head-flying hours count.
        assert_eq!(value(&a, "power_on_hours"), Some(80_774));
        assert_eq!(value(&a, "written_tb"), Some(82));
        assert_eq!(value(&a, "read_tb"), Some(358));
        assert_eq!(
            value(&a, "workload_tb_per_year"),
            Some((82 + 358) * 8766 / 80_774)
        );
        let wd = |id: u8| match id {
            1 => Some(12),
            5 => Some(8),
            9 => Some(20000),
            197 => Some(3),
            194 => Some(0),
            _ => None,
        };
        let b = values(measures, OTHER, wd);
        assert_eq!(value(&b, "read_errors"), Some(12));
        assert_eq!(value(&b, "reallocated_sectors"), Some(8));
        assert_eq!(value(&b, "pending_sectors"), Some(3));
        assert_eq!(value(&b, "temperature"), None);
        assert_eq!(value(&b, "spin_retries"), None);
    }

    /// Every measure in the data is one this code decodes, from the attributes it expects.
    #[test]
    fn every_measure_is_known() {
        for m in super::super::DATA.measures {
            assert!(
                super::decoding(m.name).is_some(),
                "{} is not decoded",
                m.name
            );
            assert_eq!(m.bounds.first(), Some(&0));
            assert!(m.bounds.windows(2).all(|w| w[0] < w[1]));
        }
        let attributes = |name: &str| {
            super::super::DATA
                .measures
                .iter()
                .find(|m| m.name == name)
                .unwrap()
                .attributes
        };
        assert_eq!(attributes("power_on_hours"), [9, 240]);
        assert_eq!(attributes("workload_tb_per_year"), [241, 242, 9]);
    }
}

//! Backblaze's drive statistics, as drive-failure-stats releases them (<https://github.com/nikarh/drive-failure-stats>,
//! whose README describes every field), compiled in: `build.rs` turns the JSON into the static [`DATA`], so nothing
//! is parsed at run time. A crate of its own, so that it is compiled only when the data changes.
//!
//! The data is derived from Backblaze Drive Stats and Backblaze's conditions for it apply (see the README).

/// The data of a JSON of `format` 1 (`build.rs` refuses another).
pub struct Data {
    /// The release it came from: `data-2026-q3`.
    pub tag: &'static str,
    pub source: Source,
    /// Every measure, in the JSON's order; [`Stats::measures`] follows it.
    pub measures: &'static [Measure],
    /// Every hard disk and every SSD.
    pub hdd: Stats,
    pub ssd: Stats,
    /// Sorted by key.
    pub models: &'static [Model],
}

pub struct Source {
    pub name: &'static str,
    pub url: &'static str,
    pub attribution: &'static str,
    pub terms: &'static str,
    pub first_day: &'static str,
    pub last_day: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Media,
    Interface,
    Mechanical,
    Usage,
}

pub struct Measure {
    pub name: &'static str,
    /// The attributes it is decoded from; the first is the one decoded.
    pub attributes: &'static [u8],
    pub group: Group,
    pub unit: &'static str,
    /// The lower bound of each range.
    pub bounds: &'static [u32],
}

/// Drive days, failures and drives of one range of a measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub drive_days: u32,
    pub failures: u32,
    pub drives: u32,
}

pub struct Stats {
    pub drives: u64,
    pub drive_days: u64,
    pub failures: u64,
    pub first_day: &'static str,
    pub last_day: &'static str,
    /// By measure (as [`Data::measures`]): one cell per range, `None` when never reported.
    pub measures: &'static [Option<&'static [Cell]>],
    pub before_failure: Before,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signs {
    pub media: u32,
    pub interface: u32,
    pub mechanical: u32,
    pub none: u32,
}

/// What the drives that failed showed (see drive-failure-stats' README).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Before {
    pub failures: u32,
    pub no_smart: u32,
    pub present: Signs,
    pub with_history: u32,
    pub rose: Signs,
}

pub struct Model {
    pub key: &'static str,
    pub names: &'static [&'static str],
    pub ssd: bool,
    pub capacity_bytes: u64,
    pub stats: Stats,
    pub cohorts: &'static [Cohort],
    /// By attribute number.
    pub attributes: &'static [Attribute],
}

/// The drives that went into service in one year (`year` 0: unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cohort {
    pub year: u16,
    pub drives: u32,
    pub drive_days: u32,
    pub failures: u32,
}

pub struct Attribute {
    pub id: u8,
    /// Raw values in powers of two: bucket 0 is 0, bucket k is 2^(k-1) to 2^k - 1.
    pub raw: &'static [Bucket],
    /// Normalized values in tens: bucket k is 10k to 10k + 9.
    pub normalized: &'static [Bucket],
}

/// Drive days and failures with a value in a bucket; empty buckets are left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub bucket: u8,
    pub drive_days: u32,
    pub failures: u32,
}

// Short constructors keep the generated file small.
const fn c(drive_days: u32, failures: u32, drives: u32) -> Cell {
    Cell {
        drive_days,
        failures,
        drives,
    }
}

const fn b(bucket: u8, drive_days: u32, failures: u32) -> Bucket {
    Bucket {
        bucket,
        drive_days,
        failures,
    }
}

const fn y(year: u16, drives: u32, drive_days: u32, failures: u32) -> Cohort {
    Cohort {
        year,
        drives,
        drive_days,
        failures,
    }
}

const fn s(media: u32, interface: u32, mechanical: u32, none: u32) -> Signs {
    Signs {
        media,
        interface,
        mechanical,
        none,
    }
}

const fn a(id: u8, raw: &'static [Bucket], normalized: &'static [Bucket]) -> Attribute {
    Attribute {
        id,
        raw,
        normalized,
    }
}

/// The data, as `build.rs` writes it: numbers as the JSON has them.
#[allow(clippy::unreadable_literal, reason = "generated")]
mod generated {
    use super::{Before, Data, Group, Measure, Model, Source, Stats, a, b, c, s, y};

    include!(concat!(env!("OUT_DIR"), "/drive_stats.rs"));
}

pub use generated::DATA;

impl Data {
    #[must_use]
    pub fn model(&self, key: &str) -> Option<&Model> {
        self.models
            .binary_search_by(|m| m.key.cmp(key))
            .ok()
            .and_then(|i| self.models.get(i))
    }
}

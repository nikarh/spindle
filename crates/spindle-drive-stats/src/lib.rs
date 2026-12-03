//! Backblaze's drive statistics, as drive-failure-stats releases them (<https://github.com/nikarh/drive-failure-stats>,
//! whose README describes every field), compiled in: `build.rs` turns the JSON into the static [`DATA`], so nothing
//! is parsed at run time. A crate of its own, so that it is compiled only when the data changes.
//!
//! The data is stored as flat tables of numbers that refer to each other by index (see [`Tables`]): no pointers,
//! so nothing to relocate, and no padding in the large tables. [`Model`], [`Stats`], [`Attribute`] and [`Buckets`]
//! are views of them.
//!
//! The data is derived from Backblaze Drive Stats and Backblaze's conditions for it apply (see the README).

/// The data of a JSON of `format` 2 (`build.rs` refuses another).
pub struct Data {
    /// The release it came from: `data-2026-q3`.
    pub tag: &'static str,
    pub source: Source,
    /// Every measure, in the JSON's order; [`Stats::cells`] follows it.
    pub measures: &'static [Measure],
    /// How each decoding's values are bucketed, by [`Decoding`].
    scales: [Scale; Decoding::ALL.len()],
    tables: Tables,
}

/// How an attribute's raw values were decoded before they were bucketed, as drive-failure-stats names them
/// (its `src/measures.rs`, `Decoding`). The server applies the same decoding to a disk's raw value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum Decoding {
    /// The raw value as it is.
    Raw,
    /// The low 32 bits.
    Low32,
    /// The low 16 bits.
    Low16,
    /// Seagate's read and seek error rates: bits 32-47.
    SeagateErrors,
    /// Command timeouts: three packed 16-bit counters (the low 16 bits), else the low 32 bits.
    Timeouts,
    /// The low 32 bits, hours; above 25 years has no value.
    Hours,
    /// The low byte, °C; outside 1-99 has no value.
    Celsius,
    /// The low 16 bits, a percentage; above 100 has no value.
    Percent,
    /// 512-byte sectors in the low 48 bits, in whole terabytes.
    Terabytes,
}

impl Decoding {
    pub const ALL: [Self; 9] = [
        Self::Raw,
        Self::Low32,
        Self::Low16,
        Self::SeagateErrors,
        Self::Timeouts,
        Self::Hours,
        Self::Celsius,
        Self::Percent,
        Self::Terabytes,
    ];

    /// Its name in the JSON: `celsius`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::Low32 => "low32",
            Self::Low16 => "low16",
            Self::SeagateErrors => "seagate_errors",
            Self::Timeouts => "timeouts",
            Self::Hours => "hours",
            Self::Celsius => "celsius",
            Self::Percent => "percent",
            Self::Terabytes => "terabytes",
        }
    }
}

/// How decoded values are bucketed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    /// Powers of two: bucket 0 is 0, bucket k is 2^(k-1) to 2^k - 1.
    Log2,
    /// The value itself: bucket k is k.
    Linear,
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

/// The drives that went into service in one year (`year` 0: unknown).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cohort {
    pub year: u16,
    pub drives: u32,
    pub drive_days: u32,
    pub failures: u32,
}

/// Drive days and failures with a value in a bucket; empty buckets are left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bucket {
    pub bucket: u8,
    pub drive_days: u32,
    pub failures: u32,
}

/// The tables `build.rs` writes. A row refers to rows of other tables by their index, and to a run of them by the
/// index of the first and their number.
struct Tables {
    /// The models' keys and names, one after the other: string `i` is `text[text_ends[i]..text_ends[i + 1]]`.
    text: &'static str,
    /// Where each string ends in `text`, after a leading 0.
    text_ends: &'static [u32],
    /// Sorted by key.
    models: &'static [ModelRow],
    /// Every hard disk and every SSD.
    hdd: StatsRow,
    ssd: StatsRow,
    /// Per reported measure of each [`StatsRow`], one after the other: bit `r` is set when range `r` has a cell
    /// (a range no drive was in has none).
    ranges: &'static [u16],
    /// The cells of each [`StatsRow`]'s measures, one run of a measure's ranges after the other.
    cells: &'static [Cell],
    /// The models' cohorts, a run per model.
    cohorts: &'static [Cohort],
    /// The models' attributes, a run per model, by number.
    attributes: &'static [AttributeRow],
    /// The attributes' buckets, as three columns (no padding): their number, drive days and failures.
    bucket_keys: &'static [u8],
    bucket_days: &'static [u32],
    bucket_failures: &'static [u16],
}

struct ModelRow {
    /// The index of its key in the strings; its names follow it.
    text: u16,
    names: u8,
    ssd: bool,
    capacity_bytes: u64,
    /// `YYYYMMDD`, 0 for none.
    first_day: u32,
    last_day: u32,
    stats: StatsRow,
    cohorts: u32,
    cohorts_len: u16,
    attributes: u32,
    attributes_len: u16,
}

struct StatsRow {
    drives: u64,
    drive_days: u64,
    failures: u64,
    before_failure: Before,
    /// Bit `i`: measure `i` was reported, and has an entry in `ranges`.
    measures: u32,
    /// The first measure's entry in `ranges`.
    ranges: u32,
    /// The first cell of the first measure's run.
    cells: u32,
}

struct AttributeRow {
    /// The first of its raw buckets; its normalized buckets follow them.
    buckets: u32,
    id: u8,
    raw: u8,
    normalized: u8,
    /// In the byte that would otherwise be padding.
    decoding: Decoding,
}

/// The data, as `build.rs` writes it: numbers as the JSON has them.
#[allow(clippy::unreadable_literal, reason = "generated")]
mod generated {
    use super::Decoding as D;
    use super::{
        AttributeRow, Before, Cell, Cohort, Data, Group, Measure, ModelRow, Scale, Signs, Source,
        StatsRow, Tables,
    };

    // Short constructors keep the generated file small.
    const fn c(drive_days: u32, failures: u32, drives: u32) -> Cell {
        Cell {
            drive_days,
            failures,
            drives,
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

    const fn a(buckets: u32, id: u8, raw: u8, normalized: u8, decoding: D) -> AttributeRow {
        AttributeRow {
            buckets,
            id,
            raw,
            normalized,
            decoding,
        }
    }

    include!(concat!(env!("OUT_DIR"), "/drive_stats.rs"));
}

pub use generated::{DATA, FIXTURE};

fn index(i: u32) -> usize {
    usize::try_from(i).unwrap_or(usize::MAX)
}

/// A run of `len` rows from `start`; empty when out of the table.
fn run<T>(table: &[T], start: u32, len: usize) -> &[T] {
    let start = index(start);
    table
        .get(start..start.saturating_add(len))
        .unwrap_or_default()
}

/// `YYYYMMDD` as `YYYY-MM-DD`; 0 as empty.
fn day(d: u32) -> String {
    if d == 0 {
        String::new()
    } else {
        format!("{:04}-{:02}-{:02}", d / 10000, d / 100 % 100, d % 100)
    }
}

impl Data {
    /// How the values of a decoding are bucketed, as the data's `decodings` say.
    #[must_use]
    pub fn scale(&self, decoding: Decoding) -> Scale {
        self.scales
            .get(usize::from(decoding as u8))
            .copied()
            .unwrap_or(Scale::Log2)
    }

    fn text(&self, i: usize) -> &'static str {
        let ends = self.tables.text_ends;
        let at = |i: usize| ends.get(i).map_or(0, |&e| index(e));
        self.tables.text.get(at(i)..at(i + 1)).unwrap_or_default()
    }

    fn view<'a>(&'a self, row: &'a ModelRow) -> Model<'a> {
        Model { data: self, row }
    }

    #[must_use]
    pub fn model(&self, key: &str) -> Option<Model<'_>> {
        let models = self.tables.models;
        models
            .binary_search_by(|m| self.text(m.text.into()).cmp(key))
            .ok()
            .and_then(|i| models.get(i))
            .map(|row| self.view(row))
    }

    /// Every model, sorted by key.
    pub fn models(&self) -> impl ExactSizeIterator<Item = Model<'_>> {
        self.tables.models.iter().map(|row| self.view(row))
    }

    /// Every hard disk.
    #[must_use]
    pub fn hdd(&self) -> Stats<'_> {
        Stats {
            data: self,
            row: &self.tables.hdd,
        }
    }

    /// Every SSD.
    #[must_use]
    pub fn ssd(&self) -> Stats<'_> {
        Stats {
            data: self,
            row: &self.tables.ssd,
        }
    }
}

/// A model of the data.
#[derive(Clone, Copy)]
pub struct Model<'a> {
    data: &'a Data,
    row: &'a ModelRow,
}

impl<'a> Model<'a> {
    #[must_use]
    pub fn key(self) -> &'a str {
        self.data.text(self.row.text.into())
    }

    /// How Backblaze wrote it.
    pub fn names(self) -> impl Iterator<Item = &'a str> {
        let first = usize::from(self.row.text) + 1;
        (first..first + usize::from(self.row.names)).map(move |i| self.data.text(i))
    }

    #[must_use]
    pub fn ssd(self) -> bool {
        self.row.ssd
    }

    /// The most common capacity.
    #[must_use]
    pub fn capacity_bytes(self) -> u64 {
        self.row.capacity_bytes
    }

    /// When Backblaze ran it: `YYYY-MM-DD`.
    #[must_use]
    pub fn first_day(self) -> String {
        day(self.row.first_day)
    }

    #[must_use]
    pub fn last_day(self) -> String {
        day(self.row.last_day)
    }

    #[must_use]
    pub fn stats(self) -> Stats<'a> {
        Stats {
            data: self.data,
            row: &self.row.stats,
        }
    }

    #[must_use]
    pub fn cohorts(self) -> &'a [Cohort] {
        run(
            self.data.tables.cohorts,
            self.row.cohorts,
            self.row.cohorts_len.into(),
        )
    }

    fn attribute_rows(self) -> &'a [AttributeRow] {
        run(
            self.data.tables.attributes,
            self.row.attributes,
            self.row.attributes_len.into(),
        )
    }

    /// Every attribute the model reported, by number.
    pub fn attributes(self) -> impl Iterator<Item = Attribute<'a>> {
        self.attribute_rows().iter().map(move |row| Attribute {
            tables: &self.data.tables,
            row,
        })
    }

    #[must_use]
    pub fn attribute(self, id: u8) -> Option<Attribute<'a>> {
        let rows = self.attribute_rows();
        rows.binary_search_by_key(&id, |a| a.id)
            .ok()
            .and_then(|i| rows.get(i))
            .map(|row| Attribute {
                tables: &self.data.tables,
                row,
            })
    }
}

/// The figures of a model, or of all hard disks or SSDs.
#[derive(Clone, Copy)]
pub struct Stats<'a> {
    data: &'a Data,
    row: &'a StatsRow,
}

impl<'a> Stats<'a> {
    #[must_use]
    pub fn drives(self) -> u64 {
        self.row.drives
    }

    #[must_use]
    pub fn drive_days(self) -> u64 {
        self.row.drive_days
    }

    #[must_use]
    pub fn failures(self) -> u64 {
        self.row.failures
    }

    #[must_use]
    pub fn before_failure(self) -> Before {
        self.row.before_failure
    }

    /// Measure `i`'s cells (as [`Data::measures`]); `None` when it was never reported.
    #[must_use]
    pub fn cells(self, i: usize) -> Option<Cells<'a>> {
        let mask = self.row.measures;
        if i >= 32 || mask & (1 << i) == 0 {
            return None;
        }
        let reported = index((mask & ((1 << i) - 1)).count_ones());
        let tables = &self.data.tables;
        let masks = run(tables.ranges, self.row.ranges, reported + 1);
        let (&ranges, earlier) = masks.split_last()?;
        let start = earlier
            .iter()
            .try_fold(self.row.cells, |at, m| at.checked_add(m.count_ones()))?;
        Some(Cells {
            stored: run(tables.cells, start, index(ranges.count_ones())),
            ranges,
            len: self.data.measures.get(i)?.bounds.len(),
        })
    }
}

/// A measure's cells, one per range.
#[derive(Clone, Copy)]
pub struct Cells<'a> {
    /// Those of the ranges in `ranges`.
    stored: &'a [Cell],
    /// Bit `r`: range `r` has a stored cell; the others' are zeros.
    ranges: u16,
    len: usize,
}

impl<'a> Cells<'a> {
    #[must_use]
    pub fn len(self) -> usize {
        self.len
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Range `r`'s cell; `None` past the last range.
    #[must_use]
    pub fn get(self, r: usize) -> Option<Cell> {
        if r >= self.len {
            return None;
        }
        if r >= 16 || self.ranges & (1 << r) == 0 {
            return Some(Cell {
                drive_days: 0,
                failures: 0,
                drives: 0,
            });
        }
        let below = (self.ranges & ((1 << r) - 1)).count_ones();
        self.stored.get(index(below)).copied()
    }

    pub fn iter(self) -> impl Iterator<Item = Cell> + 'a {
        (0..self.len).filter_map(move |r| self.get(r))
    }
}

/// An attribute of a model.
#[derive(Clone, Copy)]
pub struct Attribute<'a> {
    tables: &'a Tables,
    row: &'a AttributeRow,
}

impl<'a> Attribute<'a> {
    #[must_use]
    pub fn id(self) -> u8 {
        self.row.id
    }

    fn buckets(self, skip: u8, len: u8) -> Buckets<'a> {
        let start = self.row.buckets.saturating_add(skip.into());
        let len = len.into();
        Buckets {
            keys: run(self.tables.bucket_keys, start, len),
            days: run(self.tables.bucket_days, start, len),
            failures: run(self.tables.bucket_failures, start, len),
        }
    }

    /// How its raw values were decoded before they were bucketed; [`Data::scale`] says how they were bucketed.
    #[must_use]
    pub fn decoding(self) -> Decoding {
        self.row.decoding
    }

    /// Decoded raw values in the decoding's buckets; values that decode to nothing aren't counted.
    #[must_use]
    pub fn raw(self) -> Buckets<'a> {
        self.buckets(0, self.row.raw)
    }

    /// Normalized values in tens: bucket k is 10k to 10k + 9.
    #[must_use]
    pub fn normalized(self) -> Buckets<'a> {
        self.buckets(self.row.raw, self.row.normalized)
    }
}

/// An attribute's raw or normalized buckets, in order.
#[derive(Clone, Copy)]
pub struct Buckets<'a> {
    keys: &'a [u8],
    days: &'a [u32],
    failures: &'a [u16],
}

impl<'a> Buckets<'a> {
    pub fn iter(self) -> impl Iterator<Item = Bucket> + 'a {
        self.keys.iter().zip(self.days).zip(self.failures).map(
            |((&bucket, &drive_days), &failures)| Bucket {
                bucket,
                drive_days,
                failures: failures.into(),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn json(path: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn n(v: &Value) -> u64 {
        v.as_u64().unwrap()
    }

    fn signs(v: &Value) -> Signs {
        let n = |k: &str| u32::try_from(n(&v[k])).unwrap();
        Signs {
            media: n("media"),
            interface: n("interface"),
            mechanical: n("mechanical"),
            none: n("none"),
        }
    }

    /// Every figure of the stats is the JSON's.
    fn same_stats(data: &Data, s: Stats, json: &Value) {
        assert_eq!(s.drives(), n(&json["drives"]));
        assert_eq!(s.drive_days(), n(&json["drive_days"]));
        assert_eq!(s.failures(), n(&json["failures"]));
        let b = &json["before_failure"];
        let small = |v: &Value| u32::try_from(n(v)).unwrap();
        assert_eq!(
            s.before_failure(),
            Before {
                failures: small(&b["failures"]),
                no_smart: small(&b["no_smart"]),
                present: signs(&b["present"]),
                with_history: small(&b["with_history"]),
                rose: signs(&b["rose"]),
            }
        );
        for (i, m) in data.measures.iter().enumerate() {
            let want: Option<Vec<Cell>> = json["measures"][m.name].as_array().map(|cells| {
                cells
                    .iter()
                    .map(|c| Cell {
                        drive_days: small(&c[0]),
                        failures: small(&c[1]),
                        drives: small(&c[2]),
                    })
                    .collect()
            });
            let got = s.cells(i).map(|c| c.iter().collect::<Vec<_>>());
            assert_eq!(got, want, "{}", m.name);
        }
    }

    fn buckets(json: &Value) -> Vec<Bucket> {
        json.as_array()
            .unwrap()
            .iter()
            .map(|b| Bucket {
                bucket: u8::try_from(n(&b[0])).unwrap(),
                drive_days: u32::try_from(n(&b[1])).unwrap(),
                failures: u32::try_from(n(&b[2])).unwrap(),
            })
            .collect()
    }

    /// Nothing the tables keep differs from the JSON they were written from.
    fn same(data: &Data, json: &Value) {
        let source = &json["source"];
        for (got, key) in [
            (data.source.name, "name"),
            (data.source.url, "url"),
            (data.source.attribution, "attribution"),
            (data.source.terms, "terms"),
            (data.source.first_day, "first_day"),
            (data.source.last_day, "last_day"),
        ] {
            assert_eq!(got, source[key], "{key}");
        }
        let measures = json["measures"].as_object().unwrap();
        let names: Vec<&str> = data.measures.iter().map(|m| m.name).collect();
        assert_eq!(
            names,
            measures.keys().map(String::as_str).collect::<Vec<_>>()
        );
        for m in data.measures {
            let want = &measures[m.name];
            let numbers = |v: &Value| -> Vec<u64> { v.as_array().unwrap().iter().map(n).collect() };
            assert_eq!(
                m.attributes
                    .iter()
                    .map(|&a| u64::from(a))
                    .collect::<Vec<_>>(),
                numbers(&want["attributes"])
            );
            assert_eq!(
                m.bounds.iter().map(|&b| u64::from(b)).collect::<Vec<_>>(),
                numbers(&want["bounds"])
            );
            assert_eq!(m.unit, want["unit"]);
            assert_eq!(format!("{:?}", m.group).to_lowercase(), want["group"]);
        }
        let decodings = json["decodings"].as_object().unwrap();
        assert_eq!(decodings.len(), Decoding::ALL.len());
        for d in Decoding::ALL {
            let scale = match data.scale(d) {
                Scale::Log2 => "log2",
                Scale::Linear => "linear",
            };
            assert_eq!(decodings[d.name()]["buckets"], scale, "{}", d.name());
        }
        same_stats(data, data.hdd(), &json["pooled"]["hdd"]);
        same_stats(data, data.ssd(), &json["pooled"]["ssd"]);

        let models = json["models"].as_object().unwrap();
        assert_eq!(data.models().len(), models.len());
        for (key, want) in models {
            let m = data.model(key).unwrap();
            assert_eq!(m.key(), key);
            assert_eq!(
                m.names().collect::<Vec<_>>(),
                want["names"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|n| n.as_str().unwrap())
                    .collect::<Vec<_>>()
            );
            assert_eq!(m.ssd(), want["ssd"].as_bool().unwrap());
            assert_eq!(m.capacity_bytes(), n(&want["capacity_bytes"]));
            assert_eq!(m.first_day(), want["first_day"]);
            assert_eq!(m.last_day(), want["last_day"]);
            same_stats(data, m.stats(), want);
            let cohorts: Vec<Cohort> = want["cohorts"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(year, c)| Cohort {
                    year: if year == "unknown" {
                        0
                    } else {
                        year.parse().unwrap()
                    },
                    drives: u32::try_from(n(&c[0])).unwrap(),
                    drive_days: u32::try_from(n(&c[1])).unwrap(),
                    failures: u32::try_from(n(&c[2])).unwrap(),
                })
                .collect();
            assert_eq!(m.cohorts(), cohorts);
            let attributes = want["attributes"].as_object().unwrap();
            assert_eq!(m.attributes().count(), attributes.len());
            for (id, a) in attributes {
                let got = m.attribute(id.parse().unwrap()).unwrap();
                assert_eq!(got.decoding().name(), a["decoding"], "{key} {id}");
                assert_eq!(
                    got.raw().iter().collect::<Vec<_>>(),
                    buckets(&a["raw"]),
                    "{key} {id}"
                );
                assert_eq!(
                    got.normalized().iter().collect::<Vec<_>>(),
                    buckets(&a["normalized"]),
                    "{key} {id}"
                );
            }
        }
        assert!(data.model("NOT A MODEL").is_none());
    }

    #[test]
    fn the_data_is_the_json() {
        let json = json("data/drive-failure-stats.json");
        assert_eq!(json["format"], 2);
        same(&DATA, &json);
        assert!(DATA.tag.starts_with("data-"));
    }

    #[test]
    fn the_fixture_is_its_json() {
        same(&FIXTURE, &json("fixture.json"));
    }
}

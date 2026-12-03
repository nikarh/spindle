//! Turns Backblaze's drive statistics (drive-failure-stats' JSON, which `mise run drive-stats` downloads and verifies
//! into `data/`) into static Rust (`drive_stats.rs`, of the types in `src/lib.rs`), after checking the file against
//! `drive-stats.lock`. Without the file, or with another one, the build fails and says what to run.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest as _, Sha512};

fn main() {
    drive_stats();
}

const DRIVE_STATS: &str = "drive-failure-stats.json";

/// The format of drive-failure-stats' JSON this code reads, and the only one it accepts.
const FORMAT: u64 = 2;

/// The decodings `src/lib.rs` knows (`Decoding`, in its order): the JSON's name and the variant.
const DECODINGS: [(&str, &str); 9] = [
    ("raw", "Raw"),
    ("low32", "Low32"),
    ("low16", "Low16"),
    ("seagate_errors", "SeagateErrors"),
    ("timeouts", "Timeouts"),
    ("hours", "Hours"),
    ("celsius", "Celsius"),
    ("percent", "Percent"),
    ("terabytes", "Terabytes"),
];

fn fail(message: &str) -> ! {
    panic!("\n\n{message}\n\n");
}

/// The lock's tag and the SHA-512 it names for the JSON.
fn lock(path: &Path) -> (String, String) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| fail(&format!("reading {}: {e}", path.display())));
    let mut tag = None;
    let mut sum = None;
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match (words.next(), words.next()) {
            (Some("tag"), Some(t)) => tag = Some(t.to_owned()),
            (Some(s), Some(DRIVE_STATS)) => sum = Some(s.to_ascii_lowercase()),
            _ => {}
        }
    }
    match (tag, sum) {
        (Some(tag), Some(sum)) => (tag, sum),
        _ => fail(&format!(
            "{} names no tag or no checksum of {DRIVE_STATS}: write it with `mise run drive-stats:update`",
            path.display()
        )),
    }
}

/// Checks the downloaded JSON against the lock and writes it out as static Rust, with the made-up data of
/// `fixture.json` for tests.
fn drive_stats() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let lock_path = root.join("drive-stats.lock");
    let json_path = root.join("data").join(DRIVE_STATS);
    let fixture_path = root.join("fixture.json");
    println!("cargo::rerun-if-changed={}", lock_path.display());
    println!("cargo::rerun-if-changed={}", json_path.display());
    println!("cargo::rerun-if-changed={}", fixture_path.display());
    let (tag, want) = lock(&lock_path);
    let Ok(bytes) = std::fs::read(&json_path) else {
        fail(&format!(
            "{} is missing: run `mise run drive-stats` (Backblaze's drive statistics, {tag}, downloaded and verified)",
            json_path.display()
        ));
    };
    let got = Sha512::digest(&bytes)
        .iter()
        .fold(String::new(), |mut hex, b| {
            let _ = write!(hex, "{b:02x}");
            hex
        });
    if got != want {
        fail(&format!(
            "{} is not the file drive-stats.lock names ({tag}): run `mise run drive-stats`",
            json_path.display()
        ));
    }
    let parse = |path: &Path, bytes: &[u8]| -> Value {
        serde_json::from_slice(bytes).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())))
    };
    let json = parse(&json_path, &bytes);
    let fixture = std::fs::read(&fixture_path)
        .unwrap_or_else(|e| fail(&format!("reading {}: {e}", fixture_path.display())));
    let fixture = parse(&fixture_path, &fixture);
    let mut out = Generator::new(&json).data("DATA", &tag);
    out.push_str(&Generator::new(&fixture).data("FIXTURE", "fixture"));
    let target =
        PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("drive_stats.rs");
    if let Err(e) = std::fs::write(&target, out) {
        fail(&format!("writing {}: {e}", target.display()));
    }
}

/// Writes the JSON as the tables of `src/lib.rs`.
struct Generator<'a> {
    json: &'a Value,
    /// The measures' names, in the JSON's (and the generated table's) order.
    measures: Vec<&'a str>,
    /// Every table but the models, as it is filled.
    text: String,
    text_ends: Vec<u32>,
    ranges: Vec<u16>,
    cells: String,
    cells_len: u32,
    cohorts: String,
    cohorts_len: u32,
    attributes: String,
    attributes_len: u32,
    bucket_keys: Vec<u8>,
    bucket_days: Vec<u32>,
    bucket_failures: Vec<u16>,
}

fn at<'a>(json: &'a Value, path: &[&str]) -> &'a Value {
    path.iter()
        .fold(json, |json, key| json.get(key).unwrap_or(&Value::Null))
}

/// A number that must fit the type of its column in `src/lib.rs`.
fn fit<T: TryFrom<u64>>(value: &Value, what: &str) -> T {
    value
        .as_u64()
        .and_then(|v| T::try_from(v).ok())
        .unwrap_or_else(|| {
            fail(&format!(
                "{DRIVE_STATS}: {what} is {value}, which doesn't fit a {}: widen src/lib.rs",
                std::any::type_name::<T>()
            ))
        })
}

fn int(json: &Value, path: &[&str]) -> u64 {
    fit(at(json, path), &path.join("."))
}

fn text<'a>(json: &'a Value, path: &[&str]) -> &'a str {
    at(json, path).as_str().unwrap_or_else(|| {
        fail(&format!(
            "{DRIVE_STATS}: {} is not a string",
            path.join(".")
        ))
    })
}

/// `YYYY-MM-DD` as the number `YYYYMMDD`; empty as 0.
fn day(json: &Value, path: &[&str]) -> u32 {
    let d = at(json, path).as_str().unwrap_or_default();
    if d.is_empty() {
        return 0;
    }
    let bytes = d.as_bytes();
    let well_formed = bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        });
    match d.replace('-', "").parse() {
        Ok(n) if well_formed => n,
        _ => fail(&format!(
            "{DRIVE_STATS}: {} is {d:?}, not YYYY-MM-DD",
            path.join(".")
        )),
    }
}

fn array<'a>(value: &'a Value, what: &str) -> &'a [Value] {
    value.as_array().map_or_else(
        || fail(&format!("{DRIVE_STATS}: {what} is not an array")),
        Vec::as_slice,
    )
}

fn object<'a>(value: &'a Value, what: &str) -> &'a serde_json::Map<String, Value> {
    value
        .as_object()
        .unwrap_or_else(|| fail(&format!("{DRIVE_STATS}: {what} is not an object")))
}

/// A list of numbers as a Rust slice expression.
fn slice<T: std::fmt::Display>(values: &[T]) -> String {
    let mut out = String::from("&[");
    for v in values {
        let _ = write!(out, "{v},");
    }
    out.push(']');
    out
}

/// The variant of `Decoding` a decoding's name is.
fn decoding(name: &Value, what: &str) -> &'static str {
    DECODINGS
        .iter()
        .find(|(n, _)| name.as_str() == Some(n))
        .map_or_else(
            || {
                fail(&format!(
                    "{DRIVE_STATS}: {what} has the decoding {name}, which this code doesn't know: port it to \
                     src/lib.rs (Decoding) and the server's drive_stats/decode.rs"
                ))
            },
            |(_, variant)| variant,
        )
}

/// Each decoding's `Scale`, in `Decoding`'s order, from the JSON's `decodings`.
fn scales(json: &Value) -> String {
    let decodings = object(at(json, &["decodings"]), "decodings");
    for name in decodings.keys() {
        decoding(&Value::from(name.as_str()), "decodings");
    }
    let mut out = String::new();
    for (name, _) in DECODINGS {
        let what = format!("decodings.{name}.buckets");
        let scale = match decodings.get(name).map(|d| at(d, &["buckets"]).as_str()) {
            Some(Some("log2")) => "Log2",
            Some(Some("linear")) => "Linear",
            None => fail(&format!("{DRIVE_STATS}: decodings has no {name}")),
            Some(other) => fail(&format!(
                "{DRIVE_STATS}: {what} is {other:?}, neither log2 nor linear"
            )),
        };
        let _ = write!(out, "Scale::{scale},");
    }
    out
}

impl<'a> Generator<'a> {
    fn new(json: &'a Value) -> Self {
        let format = at(json, &["format"]);
        if format.as_u64() != Some(FORMAT) {
            fail(&format!(
                "{DRIVE_STATS} is of format {format}, and this code reads only format {FORMAT} (src/lib.rs): \
                 move drive-stats.lock to a release of format {FORMAT} (`mise run drive-stats:update`), or port \
                 the new format"
            ));
        }
        let measures: Vec<&str> = object(at(json, &["measures"]), "measures")
            .keys()
            .map(String::as_str)
            .collect();
        if measures.len() > 32 {
            fail(&format!(
                "{DRIVE_STATS} has {} measures, more than StatsRow::measures holds: widen src/lib.rs",
                measures.len()
            ));
        }
        Self {
            json,
            measures,
            text: String::new(),
            text_ends: vec![0],
            ranges: Vec::new(),
            cells: String::new(),
            cells_len: 0,
            cohorts: String::new(),
            cohorts_len: 0,
            attributes: String::new(),
            attributes_len: 0,
            bucket_keys: Vec::new(),
            bucket_days: Vec::new(),
            bucket_failures: Vec::new(),
        }
    }

    /// Adds a string to the strings and returns its index.
    fn string(&mut self, s: &str) -> usize {
        self.text.push_str(s);
        let end =
            u32::try_from(self.text.len()).unwrap_or_else(|_| fail("the strings are too long"));
        self.text_ends.push(end);
        self.text_ends.len() - 2
    }

    /// `pub static {name}: Data = …;`.
    fn data(mut self, name: &str, tag: &str) -> String {
        let json = self.json;
        let mut out = format!(
            "pub static {name}: Data = Data {{ tag: {tag:?}, source: Source {{ name: {:?}, url: {:?}, \
             attribution: {:?}, terms: {:?}, first_day: {:?}, last_day: {:?} }}, scales: [{}], measures: &[",
            text(json, &["source", "name"]),
            text(json, &["source", "url"]),
            text(json, &["source", "attribution"]),
            text(json, &["source", "terms"]),
            text(json, &["source", "first_day"]),
            text(json, &["source", "last_day"]),
            scales(json),
        );
        for &name in &self.measures {
            let m = at(json, &["measures", name]);
            let group = match text(m, &["group"]) {
                "media" => "Media",
                "interface" => "Interface",
                "mechanical" => "Mechanical",
                "usage" => "Usage",
                other => fail(&format!(
                    "{DRIVE_STATS}: measure {name} has the unknown group {other}"
                )),
            };
            let numbers = |key: &str| -> Vec<u64> {
                array(at(m, &[key]), name)
                    .iter()
                    .map(|v| {
                        v.as_u64()
                            .unwrap_or_else(|| fail(&format!("{DRIVE_STATS}: {name}.{key}")))
                    })
                    .collect()
            };
            let _ = write!(
                out,
                "Measure {{ name: {name:?}, attributes: {}, group: Group::{group}, unit: {:?}, bounds: {} }},",
                slice(&numbers("attributes")),
                text(m, &["unit"]),
                slice(&numbers("bounds")),
            );
        }
        let hdd = self.stats(at(json, &["pooled", "hdd"]), "pooled.hdd");
        let ssd = self.stats(at(json, &["pooled", "ssd"]), "pooled.ssd");
        // BTreeMap order: sorted by key, as Data::model's binary search needs.
        let models = object(at(json, &["models"]), "models");
        let mut keys: Vec<&String> = models.keys().collect();
        keys.sort();
        let mut rows = String::new();
        for key in keys {
            let m = models.get(key).unwrap_or(&Value::Null);
            let row = self.model(key, m);
            rows.push_str(&row);
        }
        let _ = write!(
            out,
            "], tables: Tables {{ text: {:?}, text_ends: {}, models: &[\n{rows}], hdd: {hdd}, ssd: {ssd}, \
             ranges: {}, cells: &[{}], cohorts: &[{}], attributes: &[{}], bucket_keys: {}, bucket_days: {}, \
             bucket_failures: {} }} }};\n",
            self.text,
            slice(&self.text_ends),
            slice(&self.ranges),
            self.cells,
            self.cohorts,
            self.attributes,
            slice(&self.bucket_keys),
            slice(&self.bucket_days),
            slice(&self.bucket_failures),
        );
        out
    }

    /// A `StatsRow`, its cells added to the table.
    fn stats(&mut self, s: &Value, what: &str) -> String {
        let mut mask = 0u32;
        let first_ranges =
            u32::try_from(self.ranges.len()).unwrap_or_else(|_| fail("too many measures"));
        let first_cell = self.cells_len;
        for (i, name) in self.measures.clone().into_iter().enumerate() {
            let cells = at(s, &["measures", name]);
            if cells.is_null() {
                continue;
            }
            let ranges = array(at(self.json, &["measures", name, "bounds"]), name).len();
            let cells = array(cells, name);
            if cells.len() != ranges {
                fail(&format!(
                    "{DRIVE_STATS}: {what}'s {name} has {} cells, and the measure {ranges} ranges",
                    cells.len()
                ));
            }
            if ranges > 16 {
                fail(&format!(
                    "{DRIVE_STATS}: {name} has {ranges} ranges, more than a mask of StatsRow::ranges holds: widen src/lib.rs"
                ));
            }
            mask |= 1 << i;
            let mut stored = 0u16;
            for (r, cell) in cells.iter().enumerate() {
                let [days, failures, drives] = array(cell, name) else {
                    fail(&format!(
                        "{DRIVE_STATS}: a cell of {name} is not [drive days, failures, drives]"
                    ));
                };
                // A range no drive was in reads as zeros without a cell.
                if [days, failures, drives]
                    .iter()
                    .all(|v| v.as_u64() == Some(0))
                {
                    continue;
                }
                stored |= 1 << r;
                let _ = write!(
                    self.cells,
                    "c({},{},{}),",
                    fit::<u32>(days, name),
                    fit::<u32>(failures, name),
                    fit::<u32>(drives, name)
                );
                self.cells_len += 1;
            }
            self.ranges.push(stored);
        }
        let b = at(s, &["before_failure"]);
        let n = |path: &[&str]| fit::<u32>(at(b, path), "before_failure");
        let signs = |group: &str| {
            format!(
                "s({},{},{},{})",
                n(&[group, "media"]),
                n(&[group, "interface"]),
                n(&[group, "mechanical"]),
                n(&[group, "none"])
            )
        };
        format!(
            "StatsRow {{ drives: {}, drive_days: {}, failures: {}, before_failure: Before {{ failures: {}, \
             no_smart: {}, present: {}, with_history: {}, rose: {} }}, measures: {mask}, ranges: {first_ranges}, cells: {first_cell} }}",
            int(s, &["drives"]),
            int(s, &["drive_days"]),
            int(s, &["failures"]),
            n(&["failures"]),
            n(&["no_smart"]),
            signs("present"),
            n(&["with_history"]),
            signs("rose"),
        )
    }

    /// A `ModelRow`, its strings, cells, cohorts, attributes and buckets added to the tables.
    fn model(&mut self, key: &str, m: &Value) -> String {
        let text = self.string(key);
        let names = array(at(m, &["names"]), key);
        for name in names {
            let name = name.as_str().unwrap_or_else(|| {
                fail(&format!("{DRIVE_STATS}: a name of {key} is not a string"))
            });
            self.string(name);
        }
        let stats = self.stats(m, key);
        let first_cohort = self.cohorts_len;
        for (year, c) in object(at(m, &["cohorts"]), key) {
            let year: u16 = if year == "unknown" {
                0
            } else {
                year.parse().unwrap_or_else(|_| {
                    fail(&format!("{DRIVE_STATS}: {key} has the cohort {year}"))
                })
            };
            let [drives, days, failures] = array(c, key) else {
                fail(&format!(
                    "{DRIVE_STATS}: a cohort of {key} is not [drives, drive days, failures]"
                ));
            };
            let _ = write!(
                self.cohorts,
                "y({year},{},{},{}),",
                fit::<u32>(drives, key),
                fit::<u32>(days, key),
                fit::<u32>(failures, key)
            );
            self.cohorts_len += 1;
        }
        let first_attribute = self.attributes_len;
        let attributes = object(at(m, &["attributes"]), key);
        let mut ids: Vec<u8> = attributes
            .keys()
            .map(|id| {
                id.parse().unwrap_or_else(|_| {
                    fail(&format!("{DRIVE_STATS}: {key} has the attribute {id}"))
                })
            })
            .collect();
        ids.sort_unstable();
        for id in ids {
            let attribute = attributes.get(&id.to_string()).unwrap_or(&Value::Null);
            let first =
                u32::try_from(self.bucket_keys.len()).unwrap_or_else(|_| fail("too many buckets"));
            let mut lens = [0u8; 2];
            for (kind, len) in ["raw", "normalized"].into_iter().zip(&mut lens) {
                let buckets = array(at(attribute, &[kind]), key);
                *len = u8::try_from(buckets.len()).unwrap_or_else(|_| {
                    fail(&format!(
                        "{DRIVE_STATS}: {key}'s attribute {id} has too many buckets"
                    ))
                });
                for bucket in buckets {
                    let [bucket, days, failures] = array(bucket, key) else {
                        fail(&format!(
                            "{DRIVE_STATS}: a bucket of {key}'s attribute {id} is not [bucket, drive days, failures]"
                        ));
                    };
                    let what = format!("a bucket of {key}'s attribute {id}");
                    self.bucket_keys.push(fit(bucket, &what));
                    self.bucket_days.push(fit(days, &what));
                    self.bucket_failures.push(fit(failures, &what));
                }
            }
            let [raw, normalized] = lens;
            let decoding = decoding(
                at(attribute, &["decoding"]),
                &format!("{key}'s attribute {id}"),
            );
            let _ = write!(
                self.attributes,
                "a({first},{id},{raw},{normalized},D::{decoding}),"
            );
            self.attributes_len += 1;
        }
        let len = |n: u32, what: &str| {
            u16::try_from(n)
                .unwrap_or_else(|_| fail(&format!("{DRIVE_STATS}: {key} has too many {what}")))
        };
        format!(
            "ModelRow {{ text: {}, names: {}, ssd: {}, capacity_bytes: {}, first_day: {}, last_day: {}, \
             stats: {stats}, cohorts: {first_cohort}, cohorts_len: {}, attributes: {first_attribute}, \
             attributes_len: {} }},\n",
            u16::try_from(text).unwrap_or_else(|_| fail("too many strings")),
            u8::try_from(names.len())
                .unwrap_or_else(|_| fail(&format!("{key} has too many names"))),
            at(m, &["ssd"]).as_bool().unwrap_or_default(),
            int(m, &["capacity_bytes"]),
            day(m, &["first_day"]),
            day(m, &["last_day"]),
            len(self.cohorts_len - first_cohort, "cohorts"),
            len(self.attributes_len - first_attribute, "attributes"),
        )
    }
}

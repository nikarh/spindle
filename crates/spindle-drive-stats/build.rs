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

/// Checks the downloaded JSON against the lock and writes it out as static Rust.
fn drive_stats() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let lock_path = root.join("drive-stats.lock");
    let json_path = root.join("data").join(DRIVE_STATS);
    println!("cargo::rerun-if-changed={}", lock_path.display());
    println!("cargo::rerun-if-changed={}", json_path.display());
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
    let json: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| fail(&format!("{}: {e}", json_path.display())));
    let out = Generator::new(&json).data(&tag);
    let target =
        PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("drive_stats.rs");
    if let Err(e) = std::fs::write(&target, out) {
        fail(&format!("writing {}: {e}", target.display()));
    }
}

/// Writes the JSON as an expression of `src/lib.rs`' types.
struct Generator<'a> {
    json: &'a Value,
    /// The measures' names, in the JSON's (and the generated table's) order.
    measures: Vec<&'a str>,
    out: String,
}

fn at<'a>(json: &'a Value, path: &[&str]) -> &'a Value {
    path.iter()
        .fold(json, |json, key| json.get(key).unwrap_or(&Value::Null))
}

fn int(json: &Value, path: &[&str]) -> u64 {
    at(json, path).as_u64().unwrap_or_else(|| {
        fail(&format!(
            "{DRIVE_STATS}: {} is not a number",
            path.join(".")
        ))
    })
}

/// A count that must fit the generated tables' `u32`.
fn small(value: &Value, what: &str) -> u32 {
    value
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or_else(|| {
            fail(&format!(
                "{DRIVE_STATS}: {what} is {value}, which doesn't fit a u32: widen src/lib.rs"
            ))
        })
}

fn text<'a>(json: &'a Value, path: &[&str]) -> &'a str {
    at(json, path).as_str().unwrap_or_else(|| {
        fail(&format!(
            "{DRIVE_STATS}: {} is not a string",
            path.join(".")
        ))
    })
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

impl<'a> Generator<'a> {
    fn new(json: &'a Value) -> Self {
        let format = int(json, &["format"]);
        if format != 1 {
            fail(&format!(
                "{DRIVE_STATS} is of format {format}, and this code reads format 1 (src/lib.rs)"
            ));
        }
        let measures = object(at(json, &["measures"]), "measures")
            .keys()
            .map(String::as_str)
            .collect();
        Self {
            json,
            measures,
            out: String::new(),
        }
    }

    fn data(mut self, tag: &str) -> String {
        let json = self.json;
        let _ = write!(
            self.out,
            "pub static DATA: Data = Data {{ tag: {tag:?}, source: Source {{ name: {:?}, url: {:?}, \
             attribution: {:?}, terms: {:?}, first_day: {:?}, last_day: {:?} }}, measures: &[",
            text(json, &["source", "name"]),
            text(json, &["source", "url"]),
            text(json, &["source", "attribution"]),
            text(json, &["source", "terms"]),
            text(json, &["source", "first_day"]),
            text(json, &["source", "last_day"]),
        );
        for name in self.measures.clone() {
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
                self.out,
                "Measure {{ name: {name:?}, attributes: &{:?}, group: Group::{group}, unit: {:?}, bounds: &{:?} }},",
                numbers("attributes"),
                text(m, &["unit"]),
                numbers("bounds"),
            );
        }
        self.out.push_str("], hdd: ");
        self.stats(at(json, &["pooled", "hdd"]));
        self.out.push_str(", ssd: ");
        self.stats(at(json, &["pooled", "ssd"]));
        self.out.push_str(", models: &[\n");
        // BTreeMap order: sorted by key, as Data::model's binary search needs.
        let models = object(at(json, &["models"]), "models");
        let mut keys: Vec<&String> = models.keys().collect();
        keys.sort();
        for key in keys {
            let m = models.get(key).unwrap_or(&Value::Null);
            self.model(key, m);
        }
        self.out.push_str("] };\n");
        self.out
    }

    fn stats(&mut self, s: &Value) {
        let day = |key: &str| at(s, &[key]).as_str().unwrap_or_default().to_owned();
        let _ = write!(
            self.out,
            "Stats {{ drives: {}, drive_days: {}, failures: {}, first_day: {:?}, last_day: {:?}, measures: &[",
            at(s, &["drives"]).as_u64().unwrap_or_default(),
            at(s, &["drive_days"]).as_u64().unwrap_or_default(),
            at(s, &["failures"]).as_u64().unwrap_or_default(),
            day("first_day"),
            day("last_day"),
        );
        for name in self.measures.clone() {
            let cells = at(s, &["measures", name]);
            if cells.is_null() {
                self.out.push_str("None,");
                continue;
            }
            self.out.push_str("Some(&[");
            for cell in array(cells, name) {
                let [days, failures, drives] = array(cell, name) else {
                    fail(&format!(
                        "{DRIVE_STATS}: a cell of {name} is not [drive days, failures, drives]"
                    ));
                };
                let _ = write!(
                    self.out,
                    "c({},{},{}),",
                    small(days, name),
                    small(failures, name),
                    small(drives, name)
                );
            }
            self.out.push_str("]),");
        }
        let b = at(s, &["before_failure"]);
        let n = |path: &[&str]| small(at(b, path), "before_failure");
        let signs = |group: &str| {
            format!(
                "s({},{},{},{})",
                n(&[group, "media"]),
                n(&[group, "interface"]),
                n(&[group, "mechanical"]),
                n(&[group, "none"])
            )
        };
        let _ = write!(
            self.out,
            "], before_failure: Before {{ failures: {}, no_smart: {}, present: {}, with_history: {}, rose: {} }} }}",
            n(&["failures"]),
            n(&["no_smart"]),
            signs("present"),
            n(&["with_history"]),
            signs("rose"),
        );
    }

    fn model(&mut self, key: &str, m: &Value) {
        let names: Vec<&str> = array(at(m, &["names"]), key)
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let _ = write!(
            self.out,
            "Model {{ key: {key:?}, names: &{names:?}, ssd: {}, capacity_bytes: {}, stats: ",
            at(m, &["ssd"]).as_bool().unwrap_or_default(),
            int(m, &["capacity_bytes"]),
        );
        self.stats(m);
        self.out.push_str(", cohorts: &[");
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
                self.out,
                "y({year},{},{},{}),",
                small(drives, key),
                small(days, key),
                small(failures, key)
            );
        }
        self.out.push_str("], attributes: &[");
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
            let _ = write!(self.out, "a({id},");
            for (i, kind) in ["raw", "normalized"].into_iter().enumerate() {
                self.out.push_str(if i == 0 { "&[" } else { ",&[" });
                for bucket in array(at(attribute, &[kind]), key) {
                    let [bucket, days, failures] = array(bucket, key) else {
                        fail(&format!(
                            "{DRIVE_STATS}: a bucket of {key}'s attribute {id} is not [bucket, drive days, failures]"
                        ));
                    };
                    let _ = write!(
                        self.out,
                        "b({},{},{}),",
                        small(bucket, key),
                        small(days, key),
                        small(failures, key)
                    );
                }
                self.out.push(']');
            }
            self.out.push_str("),");
        }
        self.out.push_str("] },\n");
    }
}

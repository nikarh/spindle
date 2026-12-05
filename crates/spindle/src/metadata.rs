//! What each tracked value is: its name and description, which way is good, and what kind of trouble a change of it
//! points at ([`Kind`]).
//!
//! Names, descriptions and the observed failure rates of SMART attributes come from Scrutiny
//! (<https://github.com/AnalogJ/scrutiny>, MIT; `metadata/scrutiny.json`, made by `mise run metadata`). The kinds, and
//! everything that isn't a SMART attribute (SATA link counters, btrfs device statistics), are spindle's own.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

#[cfg(test)]
use ts_rs::TS;

/// What a change of a value points at, and so how much a rise of it counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The medium itself: sectors that can't be read or were remapped, checksum failures. A rise is the disk's own
    /// fault.
    Media,
    /// The path to the disk: cable, connector, controller, power. A rise says "check the cable", not "replace the
    /// disk".
    Link,
    /// Moving parts: spin-up retries, calibration.
    Mechanical,
    /// Flash endurance: wear, spare blocks.
    Wear,
    Temperature,
    /// Counters and figures that say nothing about health by themselves (hours, start counts, bytes written).
    Info,
}

impl Kind {
    /// Whether a rise of the raw value counts as change worth showing.
    pub fn tracked(self) -> bool {
        matches!(self, Self::Media | Self::Link | Self::Mechanical)
    }
}

/// Which way a value is good.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "snake_case")]
pub enum Ideal {
    Low,
    High,
    #[serde(rename = "")]
    None,
}

/// Which of a SMART attribute's numbers to chart and compare: the vendor's raw value means little for some.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all = "snake_case")]
pub enum Display {
    Raw,
    Normalized,
}

/// Backblaze's observed annual failure rate of disks whose value was in `low..=high`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
#[serde(rename_all(serialize = "camelCase"))]
pub struct Threshold {
    pub low: i64,
    pub high: i64,
    pub annual_failure_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(TS), ts(export, export_to = "api.ts"))]
pub struct Meta {
    pub name: String,
    pub description: String,
    pub kind: Kind,
    pub ideal: Ideal,
    /// Scrutiny counts it as critical: it predicts failure on its own.
    pub critical: bool,
    pub display: Display,
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thresholds: Vec<Threshold>,
}

impl Meta {
    /// Backblaze's annual failure rate for disks with this value, when known.
    pub fn failure_rate(&self, value: i64) -> Option<f64> {
        self.thresholds
            .iter()
            .find(|t| t.low <= value && value <= t.high)
            .map(|t| t.annual_failure_rate)
    }
}

#[derive(Deserialize)]
struct ScrutinyFile {
    ata: Vec<ScrutinyAttribute>,
    nvme: Vec<ScrutinyAttribute>,
    scsi: Vec<ScrutinyAttribute>,
}

#[derive(Deserialize)]
struct ScrutinyAttribute {
    key: String,
    name: String,
    description: String,
    ideal: Ideal,
    critical: bool,
    #[serde(default)]
    display_type: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    thresholds: Vec<Threshold>,
}

/// The kind of a key, where spindle knows better than "info".
fn kind_of(key: &str) -> Kind {
    match key {
        // Reallocated sectors and events, pending and offline-uncorrectable sectors, reported uncorrectable errors,
        // end-to-end (cache) errors, read errors after retries.
        "ata.5"
        | "ata.196"
        | "ata.197"
        | "ata.198"
        | "ata.187"
        | "ata.184"
        | "ata.183"
        | "ata.200"
        | "ata.201"
        | "nvme.media_errors"
        | "nvme.critical_warning"
        | "scsi.scsi_grown_defect_list"
        | "scsi.read_total_uncorrected_errors"
        | "scsi.write_total_uncorrected_errors"
        | "errors.logged" => Kind::Media,
        "ata.199" | "ata.188" => Kind::Link,
        // Spin-up time (3) is a measurement that drifts, not a count: it is not tracked.
        "ata.10" | "ata.11" => Kind::Mechanical,
        "ata.177"
        | "ata.179"
        | "ata.180"
        | "ata.181"
        | "ata.182"
        | "ata.202"
        | "ata.231"
        | "ata.232"
        | "ata.233"
        | "nvme.percentage_used"
        | "nvme.available_spare" => Kind::Wear,
        "ata.190" | "ata.194" | "nvme.temperature" | "temp" => Kind::Temperature,
        k if k.starts_with("btrfs.") => match k {
            "btrfs.corruption_errs"
            | "btrfs.read_errs"
            | "btrfs.write_errs"
            | "btrfs.generation_errs" => Kind::Media,
            // Flush errors are lost writes on the way to the disk: a cable or a controller more often than the disk.
            _ => Kind::Link,
        },
        k if k.starts_with("phy.") => Kind::Link,
        _ => Kind::Info,
    }
}

/// Values that aren't SMART attributes Scrutiny knows.
fn own() -> Vec<(&'static str, &'static str, &'static str, Ideal)> {
    vec![
        (
            "temp",
            "Temperature",
            "The disk's current temperature, °C.",
            Ideal::None,
        ),
        (
            "power_on_hours",
            "Power-on Hours",
            "Hours the disk has been powered on.",
            Ideal::None,
        ),
        (
            "power_cycles",
            "Power Cycles",
            "How many times the disk was powered on.",
            Ideal::None,
        ),
        (
            "errors.logged",
            "Logged Errors",
            "Errors in the disk's own error log (ATA: commands that failed, with the sector; NVMe: error log \
             entries). Old entries stay: what matters is whether new ones appear.",
            Ideal::Low,
        ),
        (
            "btrfs.write_errs",
            "btrfs Write Errors",
            "Writes to this device that failed, as btrfs counted them (device statistics).",
            Ideal::Low,
        ),
        (
            "btrfs.read_errs",
            "btrfs Read Errors",
            "Reads from this device that failed, as btrfs counted them (device statistics).",
            Ideal::Low,
        ),
        (
            "btrfs.flush_errs",
            "btrfs Flush Errors",
            "Cache flushes this device failed. Usually the cable, controller or power rather than the medium.",
            Ideal::Low,
        ),
        (
            "btrfs.corruption_errs",
            "btrfs Corruption Errors",
            "Blocks read from this device whose checksum didn't match: the data came back wrong. A mirror copy \
             repairs them when there is one.",
            Ideal::Low,
        ),
        (
            "btrfs.generation_errs",
            "btrfs Generation Errors",
            "Blocks with an unexpected generation: writes the device acknowledged but lost.",
            Ideal::Low,
        ),
    ]
}

/// SATA PHY event counters (`smartctl -l sataphy`), by id.
#[allow(clippy::too_many_lines, reason = "a table")]
fn phy_names() -> HashMap<u16, (&'static str, &'static str)> {
    HashMap::from([
        (
            0x001,
            (
                "Command failed due to ICRC error",
                "Transfers that failed their CRC on the link.",
            ),
        ),
        (
            0x002,
            (
                "R_ERR response for data FIS",
                "Data frames the other end rejected.",
            ),
        ),
        (
            0x003,
            (
                "R_ERR response for device-to-host data FIS",
                "Data frames from the disk the host rejected.",
            ),
        ),
        (
            0x004,
            (
                "R_ERR response for host-to-device data FIS",
                "Data frames from the host the disk rejected.",
            ),
        ),
        (
            0x005,
            (
                "R_ERR response for non-data FIS",
                "Control frames the other end rejected.",
            ),
        ),
        (
            0x006,
            (
                "R_ERR response for device-to-host non-data FIS",
                "Control frames from the disk the host rejected.",
            ),
        ),
        (
            0x007,
            (
                "R_ERR response for host-to-device non-data FIS",
                "Control frames from the host the disk rejected.",
            ),
        ),
        (
            0x008,
            (
                "Device-to-host non-data FIS retries",
                "Control frames the disk had to resend.",
            ),
        ),
        (
            0x009,
            (
                "Transition from drive PhyRdy to drive PhyNRdy",
                "The link dropped (power management counts too).",
            ),
        ),
        (
            0x00A,
            (
                "Device-to-host register FISes sent due to a COMRESET",
                "Link resets by the host: boots and resumes count, as do resets after errors.",
            ),
        ),
        (
            0x00B,
            (
                "CRC errors within host-to-device FIS",
                "Frames from the host that arrived damaged.",
            ),
        ),
        (
            0x00D,
            (
                "Non-CRC errors within host-to-device FIS",
                "Frames from the host that arrived malformed.",
            ),
        ),
        (
            0x00F,
            (
                "R_ERR response for host-to-device data FIS, CRC",
                "Data frames from the host with a bad CRC.",
            ),
        ),
        (
            0x010,
            (
                "R_ERR response for host-to-device data FIS, non-CRC",
                "Malformed data frames from the host.",
            ),
        ),
        (
            0x012,
            (
                "R_ERR response for host-to-device non-data FIS, CRC",
                "Control frames from the host with a bad CRC.",
            ),
        ),
        (
            0x013,
            (
                "R_ERR response for host-to-device non-data FIS, non-CRC",
                "Malformed control frames from the host.",
            ),
        ),
    ])
}

/// Link counters that count ordinary events too (resets at boot, power management): shown, never judged.
fn phy_untracked(id: u16) -> bool {
    matches!(id, 0x009 | 0x00A)
}

static METADATA: LazyLock<HashMap<String, Meta>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    let file: Option<ScrutinyFile> = serde_json::from_str(include_str!("metadata/scrutiny.json"))
        .inspect_err(
            |e| tracing::error!(error = %e, "The embedded SMART attribute metadata doesn't parse"),
        )
        .ok();
    if let Some(file) = file {
        for a in file.ata.into_iter().chain(file.nvme).chain(file.scsi) {
            let display = match a.display_type.as_deref() {
                Some("normalized") => Display::Normalized,
                _ => Display::Raw,
            };
            let kind = kind_of(&a.key);
            map.insert(
                a.key.clone(),
                Meta {
                    name: a.name,
                    description: a.description,
                    kind,
                    ideal: a.ideal,
                    critical: a.critical,
                    display,
                    unit: a.unit.filter(|u| !u.is_empty()),
                    // Thresholds are on the displayed number; spindle shows them as context only.
                    thresholds: a.thresholds,
                },
            );
        }
    }
    for (key, name, description, ideal) in own() {
        map.insert(
            key.to_owned(),
            Meta {
                name: name.to_owned(),
                description: description.to_owned(),
                kind: kind_of(key),
                ideal,
                critical: false,
                display: Display::Raw,
                unit: (key == "temp").then(|| "°C".to_owned()),
                thresholds: Vec::new(),
            },
        );
    }
    // Scrutiny calls it "Temperature Difference" and charts the normalized value (100 minus the temperature): a
    // temperature in °C says more.
    if let Some(meta) = map.get_mut("ata.190") {
        "Airflow temperature".clone_into(&mut meta.name);
        "The disk's temperature in °C, measured where the air flows over it. Its normalized value is 100 minus the \
         temperature, so the manufacturer's threshold is a maximum: a threshold of 45 means 55 °C. A few older disks \
         report the temperature itself here, or the temperature minus 50."
            .clone_into(&mut meta.description);
        meta.display = Display::Raw;
        meta.unit = Some("°C".to_owned());
    }
    // Scrutiny charts the normalized value: the hours themselves say more (made whole where 16 bits wrapped).
    if let Some(meta) = map.get_mut("ata.9") {
        meta.display = Display::Raw;
        "Hours the disk has been powered on. Some disks count them on 16 bits, which start again from zero after \
         65,536 hours (7.5 years): Spindle adds the hours lost, from the stored history and from the disk's worst \
         rating, which stays where it was before."
            .clone_into(&mut meta.description);
    }
    map
});

/// What `key` is. Keys Spindle has no description of get a generic one, named after `fallback_name` (the name the
/// disk reports, for vendor attributes).
pub fn lookup(key: &str, fallback_name: Option<&str>) -> Meta {
    if let Some(meta) = METADATA.get(key) {
        return meta.clone();
    }
    if let Some(id) = key
        .strip_prefix("phy.")
        .and_then(|id| u16::from_str_radix(id, 16).ok())
    {
        let names = phy_names();
        let (name, description) = names.get(&id).copied().unwrap_or(("SATA PHY event", ""));
        return Meta {
            name: fallback_name.unwrap_or(name).to_owned(),
            description: description.to_owned(),
            kind: if phy_untracked(id) {
                Kind::Info
            } else {
                Kind::Link
            },
            ideal: Ideal::Low,
            critical: false,
            display: Display::Raw,
            unit: None,
            thresholds: Vec::new(),
        };
    }
    Meta {
        name: fallback_name.map_or_else(|| key.to_owned(), |n| n.replace('_', " ")),
        description: String::new(),
        kind: kind_of(key),
        ideal: Ideal::None,
        critical: false,
        display: Display::Raw,
        unit: None,
        thresholds: Vec::new(),
    }
}

/// The number of an ATA attribute that is compared and charted: Scrutiny's transforms (the temperature's low byte,
/// Seagate's three command-timeout counters), else the raw value.
pub fn comparable(key: &str, raw: i64, raw_string: Option<&str>) -> i64 {
    match key {
        "ata.194" | "ata.190" => raw & 0xFF,
        // Seagate packs three 16-bit counters; Scrutiny counts the last (lowest) one. smartctl prints them as
        // "a b c" with `-v 188,raw16`, else as the packed number.
        "ata.188" => {
            let pieces: Vec<i64> = raw_string
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(|p| p.parse().ok())
                .collect();
            match pieces.as_slice() {
                [a, b, c] if c >= b && b >= a => *c,
                _ if raw > 0xFFFF && raw >> 48 == 0 => raw & 0xFFFF,
                _ => raw,
            }
        }
        _ => raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seagate_command_timeouts_unpack() {
        assert_eq!(
            comparable("ata.188", 0x0062_0062_0063, Some("420913217635")),
            0x63
        );
        assert_eq!(comparable("ata.188", 0x0062_0062_0063, None), 0x63);
        assert_eq!(comparable("ata.188", 5, Some("0 0 5")), 5);
        assert_eq!(comparable("ata.188", 3, None), 3);
    }

    #[test]
    fn embedded_metadata_parses() {
        let reallocated = lookup("ata.5", None);
        assert_eq!(reallocated.kind, Kind::Media);
        assert!(reallocated.critical);
        assert_eq!(lookup("ata.199", None).kind, Kind::Link);
        assert_eq!(lookup("nvme.media_errors", None).kind, Kind::Media);
        assert!(METADATA.len() > 100);
    }

    #[test]
    fn unknown_keys() {
        assert_eq!(lookup("phy.001", None).kind, Kind::Link);
        assert_eq!(lookup("phy.00a", None).kind, Kind::Info);
        assert_eq!(
            lookup("ata.250", Some("Read_Error_Retry_Rate")).name,
            "Read Error Retry Rate"
        );
    }

    #[test]
    fn transforms() {
        assert_eq!(comparable("ata.194", 0x0019_0012_0021, None), 0x21);
        assert_eq!(comparable("ata.188", 4_295_032_833, Some("1 1 1")), 1);
        assert_eq!(comparable("ata.188", 7, Some("7")), 7);
    }

    #[test]
    fn failure_rates() {
        let meta = lookup("ata.5", None);
        assert!(meta.failure_rate(0).is_some());
    }
}

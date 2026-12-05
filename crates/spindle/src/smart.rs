//! smartctl's answers (`--json`), which the agent passes on as they are.

use serde_json::Value as Json;

/// One value a disk reports, by spindle's key (`ata.5`, `nvme.media_errors`, `phy.001`, `temp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub key: String,
    /// The disk's own name for it (`Reallocated_Sector_Ct`), for keys Spindle has no metadata of.
    pub name: Option<String>,
    pub raw: Option<i64>,
    pub value: Option<i64>,
    pub worst: Option<i64>,
    pub thresh: Option<i64>,
    pub raw_string: Option<String>,
    pub when_failed: Option<String>,
}

impl Reading {
    fn raw(key: impl Into<String>, raw: i64) -> Self {
        Self {
            key: key.into(),
            name: None,
            raw: Some(raw),
            value: None,
            worst: None,
            thresh: None,
            raw_string: None,
            when_failed: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestKind {
    Short,
    Long,
    /// Checks for damage from transport: never scheduled.
    Conveyance,
    /// A long test of a range of sectors: a slice of a long pass.
    Selective,
}

impl TestKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Short => "short",
            Self::Long => "long",
            Self::Conveyance => "conveyance",
            Self::Selective => "selective",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "short" => Some(Self::Short),
            "long" => Some(Self::Long),
            "conveyance" => Some(Self::Conveyance),
            "selective" => Some(Self::Selective),
            _ => None,
        }
    }
}

/// An entry of the disk's own self-test log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// `None` for kinds Spindle doesn't run (vendor, offline data collection).
    pub kind: Option<TestKind>,
    pub description: String,
    pub passed: bool,
    /// Still running (the log's entry of a test in progress).
    pub running: bool,
    /// Interrupted or aborted rather than failed.
    pub aborted: bool,
    pub status: String,
    pub lifetime_hours: i64,
    pub failing_lba: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelfTest {
    /// Percent left of the test in progress, if one is.
    pub remaining: Option<i64>,
    /// A selective self-test in progress: the first sector of the stretch it reads now.
    pub position: Option<i64>,
    /// Newest first.
    pub log: Vec<LogEntry>,
    /// How long the disk says its tests take, minutes.
    pub short_minutes: Option<i64>,
    pub long_minutes: Option<i64>,
    pub conveyance_minutes: Option<i64>,
    pub supported: bool,
    /// Selective self-tests (of a range of sectors) are supported.
    pub selective: bool,
    /// The conveyance self-test is supported.
    pub conveyance: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ok,
    /// Spun down, and left so.
    Standby,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Report {
    /// `wwn-0x…`, or `serial-<model>-<serial>`.
    pub ident: String,
    pub protocol: String,
    pub model: String,
    pub family: String,
    pub serial: String,
    pub firmware: String,
    pub capacity: i64,
    pub rotation: Option<i64>,
    pub state: State,
    /// The disk's own overall verdict.
    pub passed: Option<bool>,
    pub readings: Vec<Reading>,
    pub self_test: SelfTest,
    /// smartctl's answer as it was, for the UI.
    pub json: String,
}

fn str_at<'a>(json: &'a Json, path: &[&str]) -> Option<&'a str> {
    at(json, path).and_then(Json::as_str)
}

fn int_at(json: &Json, path: &[&str]) -> Option<i64> {
    at(json, path).and_then(Json::as_i64)
}

fn at<'a>(json: &'a Json, path: &[&str]) -> Option<&'a Json> {
    path.iter().try_fold(json, |json, key| json.get(key))
}

/// A stable identity of the disk the answer is about: its WWN, else model and serial.
pub fn ident(json: &Json) -> Option<String> {
    if let (Some(naa), Some(oui), Some(id)) = (
        int_at(json, &["wwn", "naa"]),
        int_at(json, &["wwn", "oui"]),
        int_at(json, &["wwn", "id"]),
    ) {
        return Some(format!("wwn-0x{naa:x}{oui:06x}{id:09x}"));
    }
    let serial = str_at(json, &["serial_number"])?.trim();
    if serial.is_empty() {
        return None;
    }
    let model = str_at(json, &["model_name"]).unwrap_or_default().trim();
    Some(format!("serial-{model}-{serial}").replace(char::is_whitespace, "_"))
}

/// Reads an answer of `smartctl --json -x`.
pub fn parse(text: &str) -> Result<Report, String> {
    let json: Json =
        serde_json::from_str(text).map_err(|e| format!("smartctl's answer isn't JSON: {e}"))?;
    let exit = int_at(&json, &["smartctl", "exit_status"]).unwrap_or_default();
    let messages: Vec<&str> = at(&json, &["smartctl", "messages"])
        .and_then(Json::as_array)
        .map_or_default(|m| m.iter().filter_map(|m| str_at(m, &["string"])).collect());
    // Bits 0-2: it couldn't run, open or talk to the disk; with `-n standby`, a sleeping disk exits with bit 1.
    let state = if exit & 0b10 != 0
        && messages
            .iter()
            .any(|m| m.to_ascii_uppercase().contains("STANDBY"))
    {
        State::Standby
    } else if exit & 0b11 != 0 {
        State::Error(if messages.is_empty() {
            format!("smartctl exited with {exit}")
        } else {
            messages.join("; ")
        })
    } else {
        State::Ok
    };

    let protocol = str_at(&json, &["device", "protocol"])
        .unwrap_or("ATA")
        .to_ascii_lowercase();
    let mut readings = Vec::new();
    ata_attributes(&json, &mut readings);
    nvme_health(&json, &mut readings);
    scsi_counters(&json, &mut readings);
    if let Some(t) = int_at(&json, &["temperature", "current"]) {
        readings.push(Reading::raw("temp", t));
    }
    if let Some(h) = int_at(&json, &["power_on_time", "hours"]) {
        readings.push(Reading::raw("power_on_hours", h));
    }
    if let Some(c) = int_at(&json, &["power_cycle_count"]) {
        readings.push(Reading::raw("power_cycles", c));
    }
    let logged = int_at(&json, &["ata_smart_error_log", "extended", "count"])
        .or_else(|| int_at(&json, &["ata_smart_error_log", "summary", "count"]));
    if let Some(count) = logged {
        readings.push(Reading::raw("errors.logged", count));
    }
    if let Some(table) = at(&json, &["sata_phy_event_counters", "table"]).and_then(Json::as_array) {
        for counter in table {
            if let (Some(id), Some(value)) = (int_at(counter, &["id"]), int_at(counter, &["value"]))
            {
                let mut reading = Reading::raw(format!("phy.{id:03x}"), value);
                reading.name = str_at(counter, &["name"]).map(str::to_owned);
                readings.push(reading);
            }
        }
    }

    Ok(Report {
        ident: ident(&json).unwrap_or_default(),
        protocol,
        model: str_at(&json, &["model_name"])
            .or_else(|| str_at(&json, &["scsi_model_name"]))
            .unwrap_or_default()
            .trim()
            .to_owned(),
        family: str_at(&json, &["model_family"])
            .unwrap_or_default()
            .to_owned(),
        serial: str_at(&json, &["serial_number"])
            .unwrap_or_default()
            .trim()
            .to_owned(),
        firmware: str_at(&json, &["firmware_version"])
            .unwrap_or_default()
            .to_owned(),
        capacity: int_at(&json, &["user_capacity", "bytes"])
            .or_else(|| int_at(&json, &["nvme_total_capacity"]))
            .unwrap_or_default(),
        rotation: int_at(&json, &["rotation_rate"]),
        state,
        passed: at(&json, &["smart_status", "passed"]).and_then(Json::as_bool),
        readings,
        self_test: self_test(&json),
        json: text.to_owned(),
    })
}

fn ata_attributes(json: &Json, readings: &mut Vec<Reading>) {
    let Some(table) = at(json, &["ata_smart_attributes", "table"]).and_then(Json::as_array) else {
        return;
    };
    for a in table {
        let Some(id) = int_at(a, &["id"]) else {
            continue;
        };
        let when_failed = str_at(a, &["when_failed"]).filter(|w| !w.is_empty());
        readings.push(Reading {
            key: format!("ata.{id}"),
            name: str_at(a, &["name"]).map(str::to_owned),
            raw: int_at(a, &["raw", "value"]),
            value: int_at(a, &["value"]),
            worst: int_at(a, &["worst"]),
            thresh: int_at(a, &["thresh"]),
            raw_string: str_at(a, &["raw", "string"]).map(str::to_owned),
            when_failed: when_failed.map(str::to_owned),
        });
    }
}

const NVME_FIELDS: &[&str] = &[
    "critical_warning",
    "temperature",
    "available_spare",
    "available_spare_threshold",
    "percentage_used",
    "data_units_read",
    "data_units_written",
    "host_reads",
    "host_writes",
    "controller_busy_time",
    "power_cycles",
    "power_on_hours",
    "unsafe_shutdowns",
    "media_errors",
    "num_err_log_entries",
    "warning_temp_time",
    "critical_comp_time",
];

fn nvme_health(json: &Json, readings: &mut Vec<Reading>) {
    let Some(log) = json.get("nvme_smart_health_information_log") else {
        return;
    };
    for field in NVME_FIELDS {
        if let Some(raw) = int_at(log, &[field]) {
            readings.push(Reading::raw(format!("nvme.{field}"), raw));
        }
    }
}

const SCSI_FIELDS: &[&str] = &[
    "errors_corrected_by_eccfast",
    "errors_corrected_by_eccdelayed",
    "errors_corrected_by_rereads_rewrites",
    "total_errors_corrected",
    "correction_algorithm_invocations",
    "total_uncorrected_errors",
];

fn scsi_counters(json: &Json, readings: &mut Vec<Reading>) {
    if let Some(defects) = int_at(json, &["scsi_grown_defect_list"]) {
        readings.push(Reading::raw("scsi.scsi_grown_defect_list", defects));
    }
    for direction in ["read", "write"] {
        let Some(log) = at(json, &["scsi_error_counter_log", direction]) else {
            continue;
        };
        for field in SCSI_FIELDS {
            if let Some(raw) = int_at(log, &[field]) {
                readings.push(Reading::raw(format!("scsi.{direction}_{field}"), raw));
            }
        }
    }
}

fn test_kind(description: &str) -> Option<TestKind> {
    let d = description.to_ascii_lowercase();
    if d.contains("short") {
        Some(TestKind::Short)
    } else if d.contains("conveyance") {
        Some(TestKind::Conveyance)
    } else if d.contains("selective") {
        Some(TestKind::Selective)
    } else if d.contains("extended") || d.contains("long") {
        Some(TestKind::Long)
    } else {
        None
    }
}

/// A selective self-test in progress says which stretch of its span it reads: exact, where the percentage is in tens.
fn selective_position(json: &Json) -> Option<i64> {
    at(json, &["ata_smart_selective_self_test_log", "table"])
        .and_then(Json::as_array)?
        .iter()
        .filter(|span| str_at(span, &["status", "string"]) == Some("Self_test_in_progress"))
        .find_map(|span| int_at(span, &["current_lba_min"]))
}

/// An ATA capability flag of `ata_smart_data.capabilities`.
fn capability(json: &Json, name: &str) -> bool {
    at(json, &["ata_smart_data", "capabilities", name])
        .and_then(Json::as_bool)
        .unwrap_or_default()
}

fn self_test(json: &Json) -> SelfTest {
    let mut test = SelfTest::default();
    // ATA: the status byte's high nibble is 0xF while a test runs, the low one the tenths left.
    if let Some(status) = at(json, &["ata_smart_data", "self_test", "status"]) {
        test.supported = true;
        let value = int_at(status, &["value"]).unwrap_or_default();
        if value >> 4 == 0xF {
            test.remaining =
                Some(int_at(status, &["remaining_percent"]).unwrap_or((value & 0xF) * 10));
        }
    }
    if test.remaining.is_some() {
        test.position = selective_position(json);
    }
    test.selective = capability(json, "selective_self_test_supported");
    test.conveyance = capability(json, "conveyance_self_test_supported");
    if let Some(minutes) = at(json, &["ata_smart_data", "self_test", "polling_minutes"]) {
        test.short_minutes = int_at(minutes, &["short"]);
        test.long_minutes = int_at(minutes, &["extended"]);
        test.conveyance_minutes = int_at(minutes, &["conveyance"]);
    }

    let table = at(json, &["ata_smart_self_test_log", "extended", "table"])
        .or_else(|| at(json, &["ata_smart_self_test_log", "standard", "table"]))
        .and_then(Json::as_array);
    for entry in table.into_iter().flatten() {
        let description = str_at(entry, &["type", "string"])
            .unwrap_or_default()
            .to_owned();
        let status_value = int_at(entry, &["status", "value"]).unwrap_or_default();
        let status = str_at(entry, &["status", "string"])
            .unwrap_or_default()
            .to_owned();
        // Status values (ATA): 0 passed, 1 aborted by host, 2 interrupted by reset, 3-8 failures, 15 in progress.
        let code = status_value >> 4 & 0xF;
        let code = if status_value > 0xF {
            code
        } else {
            status_value
        };
        test.log.push(LogEntry {
            kind: test_kind(&description),
            description,
            passed: at(entry, &["status", "passed"])
                .and_then(Json::as_bool)
                .unwrap_or(code == 0),
            running: code == 0xF,
            aborted: matches!(code, 1 | 2),
            status,
            lifetime_hours: int_at(entry, &["lifetime_hours"]).unwrap_or_default(),
            failing_lba: int_at(entry, &["lba"]),
        });
    }

    // NVMe.
    if let Some(log) = json.get("nvme_self_test_log") {
        test.supported = true;
        let current = int_at(log, &["current_self_test_operation", "value"]).unwrap_or_default();
        if current != 0 {
            let done = int_at(log, &["current_self_test_completion_percent"]).unwrap_or_default();
            test.remaining = Some(100 - done);
        }
        for entry in log
            .get("table")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            let code = int_at(entry, &["self_test_code", "value"]).unwrap_or_default();
            let result = int_at(entry, &["self_test_result", "value"]).unwrap_or_default();
            test.log.push(LogEntry {
                kind: match code {
                    1 => Some(TestKind::Short),
                    2 => Some(TestKind::Long),
                    _ => None,
                },
                description: str_at(entry, &["self_test_code", "string"])
                    .unwrap_or_default()
                    .to_owned(),
                passed: result == 0,
                running: false,
                // 1 aborted by command, 2 by reset, 3 by namespace removal, 4 by format.
                aborted: (1..=4).contains(&result),
                status: str_at(entry, &["self_test_result", "string"])
                    .unwrap_or_default()
                    .to_owned(),
                lifetime_hours: int_at(entry, &["power_on_hours"]).unwrap_or_default(),
                failing_lba: int_at(entry, &["lba"]),
            });
        }
    }
    if let Some(minutes) = int_at(json, &["nvme_controller_capabilities", "self_test_minutes"]) {
        test.long_minutes = Some(minutes);
    }
    test
}

/// Whether an answer to a command (not a read) says it worked.
pub fn check(answer: &str) -> Result<(), String> {
    let json: Json =
        serde_json::from_str(answer).map_err(|e| format!("smartctl's answer isn't JSON: {e}"))?;
    let exit = int_at(&json, &["smartctl", "exit_status"]).unwrap_or_default();
    if exit & 0b111 != 0 {
        return Err(failure(&json, exit));
    }
    Ok(())
}

fn failure(json: &Json, exit: i64) -> String {
    let messages: Vec<&str> = at(json, &["smartctl", "messages"])
        .and_then(Json::as_array)
        .map_or_default(|m| m.iter().filter_map(|m| str_at(m, &["string"])).collect());
    if messages.is_empty() {
        format!("smartctl exited with {exit}")
    } else {
        messages.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Report {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/smartctl")
            .join(name);
        parse(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn reading<'a>(report: &'a Report, key: &str) -> &'a Reading {
        report.readings.iter().find(|r| r.key == key).unwrap()
    }

    #[test]
    fn selective_test_position() {
        // As smartctl reports a slice in progress: the percentage in tens, the stretch read now exact. Spans not in use
        // carry the same status value.
        let json: Json = serde_json::json!({
            "ata_smart_data": {"self_test": {"status": {"value": 249, "remaining_percent": 90}}},
            "ata_smart_selective_self_test_log": {"table": [
                {"lba_min": 0, "lba_max": 2_447_117_321_i64,
                 "status": {"value": 249, "string": "Self_test_in_progress", "remaining_percent": 9},
                 "current_lba_min": 1_188_906_416_i64, "current_lba_max": 1_188_971_951_i64},
                {"lba_min": 0, "lba_max": 0, "status": {"value": 249, "string": "Not_testing"}}
            ]}
        });
        let test = self_test(&json);
        assert_eq!(test.remaining, Some(90));
        assert_eq!(test.position, Some(1_188_906_416));
        // No test running: no position, whatever the log has left.
        let idle: Json = serde_json::json!({
            "ata_smart_data": {"self_test": {"status": {"value": 0}}},
            "ata_smart_selective_self_test_log": {"table": [
                {"lba_min": 0, "lba_max": 9, "status": {"value": 0, "string": "Completed"}, "current_lba_min": 5}
            ]}
        });
        assert_eq!(self_test(&idle).position, None);
    }

    #[test]
    fn hdd_with_link_errors() {
        let report = fixture("hdd-crc.json");
        assert_eq!(report.state, State::Ok);
        assert_eq!(report.protocol, "ata");
        assert!(report.ident.starts_with("wwn-0x5"));
        assert_eq!(reading(&report, "ata.199").raw, Some(20));
        let airflow = reading(&report, "ata.190");
        assert_eq!(airflow.when_failed.as_deref(), Some("past"));
        assert!(report.readings.iter().any(|r| r.key == "phy.00a"));
        assert!(report.self_test.supported);
        assert_eq!(report.passed, Some(true));
    }

    #[test]
    fn self_test_log() {
        let report = fixture("hdd.json");
        let log = &report.self_test.log;
        assert_ne!(log.as_slice(), []);
        assert_eq!(log[0].kind, Some(TestKind::Short));
        assert!(log[0].passed);
        assert!(log[0].lifetime_hours > 0);
        assert!(report.self_test.long_minutes.unwrap() > 60);
    }

    #[test]
    fn selective_support() {
        assert!(fixture("hdd.json").self_test.selective);
        assert!(!fixture("ssd.json").self_test.selective);
        assert_eq!(test_kind("Selective offline"), Some(TestKind::Selective));
    }

    #[test]
    fn conveyance() {
        let hdd = fixture("hdd.json").self_test;
        assert!(hdd.conveyance);
        assert_eq!(hdd.conveyance_minutes, Some(2));
        assert!(!fixture("ssd.json").self_test.conveyance);
        assert_eq!(test_kind("Conveyance offline"), Some(TestKind::Conveyance));
        assert_eq!(TestKind::parse("conveyance"), Some(TestKind::Conveyance));
    }

    #[test]
    fn idents() {
        let json: Json = serde_json::json!({"wwn": {"naa": 5, "oui": 3152, "id": 0x1234_5678_u64}});
        assert_eq!(ident(&json).unwrap(), "wwn-0x5000c50012345678");
        let json: Json = serde_json::json!({"model_name": "Some SSD", "serial_number": "S123"});
        assert_eq!(ident(&json).unwrap(), "serial-Some_SSD-S123");
    }

    #[test]
    fn standby() {
        let report = parse(
            r#"{"smartctl":{"exit_status":2,"messages":[{"string":"Device is in STANDBY mode, exit(2)","severity":"information"}]},
                "device":{"name":"/dev/sda","protocol":"ATA"}}"#,
        )
        .unwrap();
        assert_eq!(report.state, State::Standby);
    }
}

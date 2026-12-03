//! `spindle import-scrutiny`: history from Scrutiny (<https://github.com/AnalogJ/scrutiny>).
//!
//! Scrutiny keeps its disks in SQLite and their readings in InfluxDB, downsampled into buckets as they age (`metrics`,
//! `metrics_weekly`, `metrics_monthly`, `metrics_yearly`). The import takes its API's device summary (`GET
//! /api/summary`) for the disks, and InfluxDB's CSV answers of a query of each bucket for the readings; see the
//! README for the commands. Readings go in before anything spindle read itself, only where they change.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::Value;
use sqlx::SqlitePool;

use crate::db::{self, Stored};
use crate::health::Level;

#[derive(Debug, Default)]
struct Device {
    wwn: String,
    model: String,
    serial: String,
    firmware: String,
    protocol: String,
    capacity: i64,
    name: String,
}

fn devices(summary: &str) -> Result<Vec<Device>, String> {
    let json: Value =
        serde_json::from_str(summary).map_err(|e| format!("the summary isn't JSON: {e}"))?;
    let summary = json
        .pointer("/data/summary")
        .and_then(Value::as_object)
        .ok_or("the summary has no data.summary: is it Scrutiny's GET /api/summary?")?;
    let text = |d: &Value, key: &str| {
        d.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned()
    };
    Ok(summary
        .values()
        .filter_map(|entry| entry.get("device"))
        .map(|d| Device {
            wwn: text(d, "wwn"),
            model: text(d, "model_name"),
            serial: text(d, "serial_number"),
            firmware: text(d, "firmware"),
            protocol: text(d, "device_protocol").to_ascii_lowercase(),
            capacity: d
                .get("capacity")
                .and_then(Value::as_i64)
                .unwrap_or_default(),
            name: text(d, "device_name"),
        })
        .filter(|d| !d.wwn.is_empty())
        .collect())
}

/// One field's value at one time, of one disk.
#[derive(Debug, Clone, PartialEq)]
enum Field {
    Number(f64),
    Text(String),
}

/// InfluxDB's (annotated) CSV: tables, each after its own header line; `_time`, `_value`, `_field`, `device_wwn`.
/// Returns, by disk and time, every field.
fn readings(
    csv: &str,
    into: &mut BTreeMap<String, BTreeMap<i64, HashMap<String, Field>>>,
) -> Result<usize, String> {
    let mut header: Option<HashMap<String, usize>> = None;
    let mut count = 0;
    for line in csv.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            header = None;
            continue;
        }
        let cells = split_csv(line);
        if cells.iter().any(|c| c == "_time") && cells.iter().any(|c| c == "_value") {
            header = Some(
                cells
                    .iter()
                    .enumerate()
                    .map(|(i, c)| (c.clone(), i))
                    .collect(),
            );
            continue;
        }
        if cells.get(1).is_some_and(|c| c == "error") {
            return Err(format!("InfluxDB answered with an error: {line}"));
        }
        let Some(header) = &header else { continue };
        let cell = |name: &str| {
            header
                .get(name)
                .and_then(|&i| cells.get(i))
                .map(String::as_str)
        };
        let (Some(time), Some(value), Some(field), Some(wwn)) = (
            cell("_time"),
            cell("_value"),
            cell("_field"),
            cell("device_wwn"),
        ) else {
            continue;
        };
        let measurement = cell("_measurement").unwrap_or("smart");
        let Ok(ts) = time.parse::<jiff::Timestamp>() else {
            continue;
        };
        let value = value
            .parse::<f64>()
            .map_or_else(|_| Field::Text(value.to_owned()), Field::Number);
        // The `temp` measurement is the temperature history; `smart` holds every attribute.
        let field = if measurement == "temp" {
            "temp".to_owned()
        } else {
            field.to_owned()
        };
        into.entry(wwn.to_owned())
            .or_default()
            .entry(ts.as_second())
            .or_default()
            .insert(field, value);
        count += 1;
    }
    Ok(count)
}

fn split_csv(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cell.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => cells.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    cells.push(cell);
    cells
}

#[allow(clippy::cast_possible_truncation)]
fn int(field: Option<&Field>) -> Option<i64> {
    match field? {
        Field::Number(n) => Some(n.round() as i64),
        Field::Text(_) => None,
    }
}

fn text(field: Option<&Field>) -> Option<String> {
    match field? {
        Field::Text(t) if !t.is_empty() => Some(t.clone()),
        Field::Number(n) => Some(n.to_string()),
        Field::Text(_) => None,
    }
}

/// Spindle's values of one moment of Scrutiny's fields.
fn values(protocol: &str, fields: &HashMap<String, Field>) -> BTreeMap<String, Stored> {
    let mut out: BTreeMap<String, Stored> = BTreeMap::new();
    for (name, field) in fields {
        match name.as_str() {
            "temp" => out.entry("temp".to_owned()).or_default().raw = int(Some(field)),
            "power_on_hours" => {
                out.entry("power_on_hours".to_owned()).or_default().raw = int(Some(field));
            }
            "power_cycle_count" => {
                out.entry("power_cycles".to_owned()).or_default().raw = int(Some(field));
            }
            _ => {}
        }
    }
    let attributes: std::collections::BTreeSet<&str> = fields
        .keys()
        .filter_map(|k| k.strip_prefix("attr."))
        .filter_map(|k| k.rsplit_once('.').map(|(id, _)| id))
        .collect();
    for id in attributes {
        let get = |sub: &str| fields.get(&format!("attr.{id}.{sub}"));
        let key = match protocol {
            "nvme" => format!("nvme.{id}"),
            "scsi" => format!("scsi.{id}"),
            _ => format!("ata.{id}"),
        };
        let stored = if protocol == "ata" {
            Stored {
                ts: 0,
                raw: int(get("raw_value")),
                value: int(get("value")),
                worst: int(get("worst")),
                thresh: int(get("thresh")),
                raw_string: text(get("raw_string")),
                when_failed: text(get("when_failed")),
            }
        } else {
            Stored {
                raw: int(get("value")),
                ..Stored::default()
            }
        };
        if stored.raw.is_some() || stored.value.is_some() {
            out.insert(key, stored);
        }
    }
    out
}

pub async fn run(
    pool: &SqlitePool,
    summary: &Path,
    csvs: &[std::path::PathBuf],
) -> Result<String, String> {
    let read =
        |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let devices = devices(&read(summary)?)?;
    let mut by_disk = BTreeMap::new();
    let mut fields = 0;
    for csv in csvs {
        fields +=
            readings(&read(csv)?, &mut by_disk).map_err(|e| format!("{}: {e}", csv.display()))?;
    }
    let mut report = Vec::new();
    for device in devices {
        let Some(moments) = by_disk.get(&device.wwn) else {
            report.push(format!("{} ({}): no readings", device.model, device.serial));
            continue;
        };
        // As smart::ident makes it: the WWN, else model and serial (Scrutiny keys every disk by a "wwn", which
        // for disks without one is something else).
        let ident = if device.wwn.starts_with("0x") {
            format!("wwn-{}", device.wwn.to_ascii_lowercase())
        } else {
            format!("serial-{}-{}", device.model, device.serial).replace(char::is_whitespace, "_")
        };
        let first = moments.keys().next().copied().unwrap_or_default();
        let last = moments.keys().next_back().copied().unwrap_or_default();
        let existing = sqlx::query_scalar!(
            "SELECT id FROM devices WHERE ident = ? OR (serial = ? AND model = ? AND serial != '') LIMIT 1",
            ident,
            device.serial,
            device.model
        )
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?;
        let id = match existing {
            Some(id) => {
                sqlx::query!("UPDATE devices SET first_seen = MIN(first_seen, ?) WHERE id = ?", first, id)
                    .execute(pool)
                    .await
                    .map_err(|e| e.to_string())?;
                id
            }
            None => sqlx::query_scalar!(
                r#"INSERT INTO devices (ident, protocol, model, serial, firmware, capacity, name, first_seen, last_seen)
                   VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id AS "id!""#,
                ident,
                device.protocol,
                device.model,
                device.serial,
                device.firmware,
                device.capacity,
                device.name,
                first,
                last
            )
            .fetch_one(pool)
            .await
            .map_err(|e| e.to_string())?,
        };
        // Key → its values over time.
        let mut series: BTreeMap<String, Vec<Stored>> = BTreeMap::new();
        for (ts, fields) in moments {
            for (key, mut stored) in values(&device.protocol, fields) {
                stored.ts = *ts;
                series.entry(key).or_default().push(stored);
            }
            sqlx::query!(
                "INSERT OR IGNORE INTO observations (device_id, ts, state, imported) VALUES (?, ?, 'ok', 1)",
                id,
                ts
            )
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        let mut points = 0;
        for (key, values) in &series {
            points += db::import(pool, id, key, values)
                .await
                .map_err(|e| e.to_string())?;
        }
        let message = format!(
            "Imported {points} values from Scrutiny ({} readings, {} to {})",
            moments.len(),
            day(first),
            day(last)
        );
        db::event(
            pool,
            db::now(),
            Some(id),
            None,
            "import",
            Level::Ok,
            &message,
        )
        .await
        .map_err(|e| e.to_string())?;
        report.push(format!("{} ({}): {message}", device.model, device.serial));
    }
    Ok(format!("{fields} fields read.\n{}", report.join("\n")))
}

fn day(ts: i64) -> String {
    jiff::Timestamp::from_second(ts).map_or_default(|t| t.strftime("%Y-%m-%d").to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSV: &str = ",result,table,_start,_stop,_time,_value,_field,_measurement,device_protocol,device_wwn
,_result,0,1970-01-01T00:00:00Z,2026-12-03T13:40:27Z,2026-01-01T15:00:00Z,0,attr.199.raw_value,smart,ATA,0x5000c50000000001
,_result,0,1970-01-01T00:00:00Z,2026-12-03T13:40:27Z,2026-03-01T00:00:00Z,20,attr.199.raw_value,smart,ATA,0x5000c50000000001
,_result,1,1970-01-01T00:00:00Z,2026-12-03T13:40:27Z,2026-03-01T00:00:00Z,200,attr.199.value,smart,ATA,0x5000c50000000001
,_result,2,1970-01-01T00:00:00Z,2026-12-03T13:40:27Z,2026-03-01T00:00:00Z,\"33 (Min/Max 26/49)\",attr.190.raw_string,smart,ATA,0x5000c50000000001

,result,table,_start,_stop,_time,_value,_field,_measurement,device_wwn
,_result,3,1970-01-01T00:00:00Z,2026-12-03T13:40:27Z,2026-01-29T15:00:00Z,26.7,temp,temp,0x5000c50000000001
";

    #[test]
    fn reads_influx_csv() {
        let mut by_disk = BTreeMap::new();
        assert_eq!(readings(CSV, &mut by_disk).unwrap(), 5);
        let moments = &by_disk["0x5000c50000000001"];
        assert_eq!(moments.len(), 3);
        let march = values("ata", moments.values().nth(2).unwrap());
        assert_eq!(march["ata.199"].raw, Some(20));
        assert_eq!(march["ata.199"].value, Some(200));
        let january_end = values("ata", moments.values().nth(1).unwrap());
        assert_eq!(january_end["temp"].raw, Some(27));
        assert!(readings(",result,table\n,error,boom\n", &mut BTreeMap::new()).is_err());
    }

    #[test]
    fn reads_the_summary() {
        let devices = devices(
            r#"{"data":{"summary":{"0x5000c50000000001":{"device":{"wwn":"0x5000c50000000001","model_name":"M",
                "serial_number":"S","device_protocol":"ATA","capacity":4000787030016,"device_name":"sda"}}}}}"#,
        )
        .unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].protocol, "ata");
    }
}

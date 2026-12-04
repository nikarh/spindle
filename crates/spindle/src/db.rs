//! The SQLite database: opening it, and storing what disks report (only what changed).

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::health::Level;
use crate::metadata::{self, Kind};
use crate::smart::Reading;

pub async fn open(path: &Path) -> Result<SqlitePool, String> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let options = SqliteConnectOptions::from_str(&format!("sqlite://{}", path.display()))
        .map_err(|e| e.to_string())?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(10))
        .pragma("temp_store", "MEMORY");
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    sqlx::migrate!()
        .run(&pool)
        .await
        .map_err(|e| format!("{}: migrating: {e}", path.display()))?;
    Ok(pool)
}

/// A value as stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stored {
    pub ts: i64,
    pub raw: Option<i64>,
    pub value: Option<i64>,
    pub worst: Option<i64>,
    pub thresh: Option<i64>,
    pub raw_string: Option<String>,
    pub when_failed: Option<String>,
}

impl Stored {
    fn of(reading: &Reading, ts: i64) -> Self {
        Self {
            ts,
            raw: reading.raw,
            value: reading.value,
            worst: reading.worst,
            thresh: reading.thresh,
            raw_string: reading.raw_string.clone(),
            when_failed: reading.when_failed.clone(),
        }
    }

    /// Whether it says the same as `other`. Raw strings with packed values change with them; temperatures' strings
    /// carry min/max that change on their own, so they don't count.
    fn same(&self, other: &Self) -> bool {
        self.raw == other.raw
            && self.value == other.value
            && self.worst == other.worst
            && self.thresh == other.thresh
            && self.when_failed == other.when_failed
    }
}

/// The latest stored value of every key of a device.
pub async fn latest(
    pool: &SqlitePool,
    device_id: i64,
) -> Result<HashMap<String, Stored>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT key AS "key!", ts AS "ts!", raw, value, worst, thresh, raw_string, when_failed
           FROM points p
           WHERE device_id = ?1 AND ts = (SELECT MAX(ts) FROM points WHERE device_id = ?1 AND key = p.key)"#,
        device_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.key,
                Stored {
                    ts: r.ts,
                    raw: r.raw,
                    value: r.value,
                    worst: r.worst,
                    thresh: r.thresh,
                    raw_string: r.raw_string,
                    when_failed: r.when_failed,
                },
            )
        })
        .collect())
}

/// What changed of a value, as an event.
fn event_of(
    key: &str,
    name: Option<&str>,
    before: &Stored,
    after: &Stored,
) -> Option<(String, Level, String, i64, i64)> {
    let meta = metadata::lookup(key, name);
    if after.when_failed != before.when_failed
        && let Some(when) = &after.when_failed
    {
        let (level, what) = if when == "past" {
            (
                Level::Notice,
                "was below the manufacturer's threshold at some time",
            )
        } else {
            (Level::Failing, "fell below the manufacturer's threshold")
        };
        let value = after.value.unwrap_or_default();
        return Some((
            "threshold".to_owned(),
            level,
            format!("{} {what}", meta.name),
            before.value.unwrap_or_default(),
            value,
        ));
    }
    if !meta.kind.tracked() {
        return None;
    }
    let old = before
        .raw
        .map(|r| metadata::comparable(key, r, before.raw_string.as_deref()))?;
    let new = after
        .raw
        .map(|r| metadata::comparable(key, r, after.raw_string.as_deref()))?;
    if new <= old {
        return None;
    }
    let level = match meta.kind {
        Kind::Media => Level::Warning,
        _ => Level::Notice,
    };
    Some((
        "rise".to_owned(),
        level,
        format!("{} rose from {old} to {new}", meta.name),
        old,
        new,
    ))
}

/// Stores the readings of one moment: each value whose latest stored value differs. Rises of tracked counters and
/// new threshold failures become events. Returns the events' messages.
pub async fn record(
    pool: &SqlitePool,
    device_id: i64,
    ts: i64,
    readings: &[Reading],
    latest: &mut HashMap<String, Stored>,
) -> Result<Vec<String>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let mut events = Vec::new();
    for reading in readings {
        let stored = Stored::of(reading, ts);
        let before = latest.get(&reading.key);
        if before.is_some_and(|b| b.same(&stored)) {
            continue;
        }
        sqlx::query!(
            "INSERT OR REPLACE INTO points (device_id, key, ts, raw, value, worst, thresh, raw_string, when_failed)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
            device_id,
            reading.key,
            ts,
            stored.raw,
            stored.value,
            stored.worst,
            stored.thresh,
            stored.raw_string,
            stored.when_failed,
        )
        .execute(&mut *tx)
        .await?;
        if let Some(before) = before
            && let Some((kind, level, message, old, new)) =
                event_of(&reading.key, reading.name.as_deref(), before, &stored)
        {
            let level = level.as_str();
            sqlx::query!(
                "INSERT INTO events (ts, device_id, kind, level, message, key, old_value, new_value)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                ts,
                device_id,
                kind,
                level,
                message,
                reading.key,
                old,
                new,
            )
            .execute(&mut *tx)
            .await?;
            events.push(message);
        }
        latest.insert(reading.key.clone(), stored);
    }
    tx.commit().await?;
    Ok(events)
}

/// Stores values from another tool's history, older than anything the device has. Each key's values go in time
/// order, each only where it differs from the one before it; rises become (imported) events. Returns the number of
/// points stored.
pub async fn import(
    pool: &SqlitePool,
    device_id: i64,
    key: &str,
    values: &[Stored],
) -> Result<usize, sqlx::Error> {
    let first_live = sqlx::query_scalar!(
        "SELECT MIN(ts) FROM points WHERE device_id = ? AND key = ? AND imported = 0",
        device_id,
        key
    )
    .fetch_one(pool)
    .await?;
    let mut tx = pool.begin().await?;
    let mut previous: Option<&Stored> = None;
    let mut stored = 0;
    for value in values {
        if first_live.is_some_and(|first| value.ts >= first) {
            break;
        }
        if previous.is_some_and(|p| p.same(value)) {
            continue;
        }
        let inserted = sqlx::query!(
            "INSERT OR IGNORE INTO points (device_id, key, ts, raw, value, worst, thresh, raw_string, when_failed,
                                           imported)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 1)",
            device_id,
            key,
            value.ts,
            value.raw,
            value.value,
            value.worst,
            value.thresh,
            value.raw_string,
            value.when_failed,
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        stored += usize::try_from(inserted).unwrap_or_default();
        if inserted > 0
            && let Some(before) = previous
            && let Some((kind, level, message, old, new)) = event_of(key, None, before, value)
        {
            let level = level.as_str();
            sqlx::query!(
                "INSERT INTO events (ts, device_id, kind, level, message, key, old_value, new_value, imported)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, 1)",
                value.ts,
                device_id,
                kind,
                level,
                message,
                key,
                old,
                new,
            )
            .execute(&mut *tx)
            .await?;
        }
        previous = Some(value);
    }
    tx.commit().await?;
    Ok(stored)
}

pub async fn event(
    pool: &SqlitePool,
    ts: i64,
    device_id: Option<i64>,
    filesystem_id: Option<i64>,
    kind: &str,
    level: Level,
    message: &str,
) -> Result<(), sqlx::Error> {
    let level = level.as_str();
    sqlx::query!(
        "INSERT INTO events (ts, device_id, filesystem_id, kind, level, message) VALUES (?, ?, ?, ?, ?, ?)",
        ts,
        device_id,
        filesystem_id,
        kind,
        level,
        message
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(key: &str, raw: i64) -> Reading {
        Reading {
            key: key.to_owned(),
            name: None,
            raw: Some(raw),
            value: Some(100),
            worst: Some(100),
            thresh: Some(0),
            raw_string: Some(raw.to_string()),
            when_failed: None,
        }
    }

    async fn pool() -> SqlitePool {
        let dir = std::env::temp_dir().join(format!("spindle-db-{}-{}", std::process::id(), now()));
        let pool = open(&dir.join("test.db")).await.unwrap();
        sqlx::query!("INSERT INTO devices (id, ident, protocol, first_seen, last_seen) VALUES (1, 'x', 'ata', 0, 0)")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn stores_changes_only_and_records_rises() {
        let pool = pool().await;
        let mut latest = latest(&pool, 1).await.unwrap();
        record(
            &pool,
            1,
            100,
            &[reading("ata.199", 0), reading("ata.9", 10)],
            &mut latest,
        )
        .await
        .unwrap();
        record(
            &pool,
            1,
            200,
            &[reading("ata.199", 0), reading("ata.9", 11)],
            &mut latest,
        )
        .await
        .unwrap();
        let events = record(
            &pool,
            1,
            300,
            &[reading("ata.199", 20), reading("ata.9", 12)],
            &mut latest,
        )
        .await
        .unwrap();
        assert_eq!(events, ["UltraDMA CRC Error Count rose from 0 to 20"]);
        let count = sqlx::query_scalar!("SELECT COUNT(*) FROM points WHERE key = 'ata.199'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 2);
        let event = sqlx::query!("SELECT message, level FROM events")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(event.level, "notice");
        assert!(event.message.contains("from 0 to 20"));

        // An import goes before the first live point only.
        let values: Vec<Stored> = [(10, 0), (20, 0), (30, 5), (150, 9)]
            .iter()
            .map(|&(ts, raw)| Stored {
                ts,
                raw: Some(raw),
                ..Stored::default()
            })
            .collect();
        let stored = import(&pool, 1, "ata.199", &values).await.unwrap();
        assert_eq!(stored, 2);
        let imported_events = sqlx::query_scalar!("SELECT COUNT(*) FROM events WHERE imported = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(imported_events, 1);
    }
}

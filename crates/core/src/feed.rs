//! The change feed native apps sync from, and the access log: what apps
//! and guests read and changed, by day.

use rusqlite::params;
use serde::Serialize;
use serde_json::Value;

use crate::store::Store;
use crate::{timefmt, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS access_log (
    day         TEXT NOT NULL,
    principal   TEXT NOT NULL,
    collection  TEXT NOT NULL,
    reads       INTEGER NOT NULL DEFAULT 0,
    writes      INTEGER NOT NULL DEFAULT 0,
    last_time   TEXT NOT NULL,
    PRIMARY KEY (day, principal, collection)
);
"#;

/// How long the access log keeps days.
const KEEP_DAYS: i64 = 90;

/// One entry in the change log.
#[derive(Debug, Clone)]
pub struct ChangeRow {
    pub seq: i64,
    pub collection: String,
    pub id: String,
    pub op: String,
    pub revision: i64,
    pub snapshot: Value,
    pub time: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccessEntry {
    pub day: String,
    pub principal: String,
    pub collection: String,
    pub reads: i64,
    pub writes: i64,
    pub last_time: String,
}

impl Store {
    /// The newest change's position, or 0.
    pub fn latest_change(&self) -> Result<i64> {
        Ok(self
            .conn()
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM changes", [], |r| {
                r.get(0)
            })?)
    }

    /// Changes after `since`, oldest first.
    pub fn changes_after(&self, since: i64, limit: i64) -> Result<Vec<ChangeRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, collection, id, op, revision, snapshot, time FROM changes
             WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![since, limit], |r| {
            let snapshot: String = r.get(5)?;
            Ok(ChangeRow {
                seq: r.get(0)?,
                collection: r.get(1)?,
                id: r.get(2)?,
                op: r.get(3)?,
                revision: r.get(4)?,
                snapshot: serde_json::from_str(&snapshot).unwrap_or(Value::Null),
                time: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A record as it was at `revision`.
    pub fn snapshot_at(&self, collection: &str, id: &str, revision: i64) -> Result<Option<Value>> {
        use rusqlite::OptionalExtension;
        let s: Option<String> = self
            .conn()
            .query_row(
                "SELECT snapshot FROM changes
                 WHERE collection = ?1 AND id = ?2 AND revision = ?3
                   AND seq >= COALESCE(
                       (SELECT MAX(seq) FROM changes WHERE collection = ?1 AND id = ?2 AND op = 'create'),
                       0
                   )
                 ORDER BY seq DESC LIMIT 1",
                params![collection, id, revision],
                |r| r.get(0),
            )
            .optional()?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()))
    }

    /// Counts a read or write by an app or guest.
    pub fn log_access(&self, principal: &str, collection: &str, write: bool) -> Result<()> {
        let now = timefmt::now();
        let day: String = now.chars().take(10).collect();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO access_log (day, principal, collection, reads, writes, last_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (day, principal, collection) DO UPDATE SET
               reads = reads + excluded.reads, writes = writes + excluded.writes, last_time = excluded.last_time",
            params![day, principal, collection, (!write) as i64, write as i64, now],
        )?;
        // Now and then, forget old days.
        if rand::random::<u8>() == 0 {
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS))
                .format("%Y-%m-%d")
                .to_string();
            conn.execute("DELETE FROM access_log WHERE day < ?1", params![cutoff])?;
        }
        Ok(())
    }

    pub fn access_log(&self, principal: Option<&str>, days: i64) -> Result<Vec<AccessEntry>> {
        let cutoff = (chrono::Utc::now() - chrono::Duration::days(days))
            .format("%Y-%m-%d")
            .to_string();
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT day, principal, collection, reads, writes, last_time FROM access_log
             WHERE day >= ?1 AND (?2 IS NULL OR principal = ?2)
             ORDER BY day DESC, principal, collection LIMIT 2000",
        )?;
        let rows = stmt.query_map(params![cutoff, principal], |r| {
            Ok(AccessEntry {
                day: r.get(0)?,
                principal: r.get(1)?,
                collection: r.get(2)?,
                reads: r.get(3)?,
                writes: r.get(4)?,
                last_time: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

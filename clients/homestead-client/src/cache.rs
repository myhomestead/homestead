//! The local copy: records, the change-feed cursor, and queued changes.

use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::{invalid, HomesteadError, Record, Result};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS records (
    collection TEXT NOT NULL,
    id         TEXT NOT NULL,
    etag       TEXT NOT NULL,
    json       TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    PRIMARY KEY (collection, id)
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS outbox (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    op         TEXT NOT NULL,
    collection TEXT NOT NULL,
    id         TEXT NOT NULL,
    body       TEXT
);
";

/// A queued change.
pub(crate) struct Queued {
    pub seq: i64,
    pub op: String,
    pub collection: String,
    pub id: String,
    pub body: Option<Value>,
}

pub(crate) struct Cache {
    conn: Mutex<Connection>,
}

fn db(e: rusqlite::Error) -> HomesteadError {
    HomesteadError::Invalid {
        detail: format!("the local copy failed: {e}"),
    }
}

/// A record from the API's JSON.
pub(crate) fn record_of(v: &Value) -> Result<Record> {
    let path = v["path"]
        .as_str()
        .ok_or_else(|| invalid("a record came back without a path"))?;
    let (collection, id) = path
        .split_once('/')
        .ok_or_else(|| invalid("a record came back with an odd path"))?;
    Ok(Record {
        collection: collection.into(),
        id: id.into(),
        path: path.into(),
        etag: v["etag"].as_str().unwrap_or_default().into(),
        json: v.to_string(),
    })
}

impl Cache {
    pub fn open(dir: &str) -> Result<Cache> {
        std::fs::create_dir_all(dir)
            .map_err(|e| invalid(format!("can't use {dir} for the local copy: {e}")))?;
        let conn =
            Connection::open(std::path::Path::new(dir).join("homestead-copy.db")).map_err(db)?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        Ok(Cache {
            conn: Mutex::new(conn),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.conn()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .map_err(db)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [key, value],
            )
            .map_err(db)?;
        Ok(())
    }

    /// Empties the copy unless it's already for `hub`.
    pub fn reset_for(&self, hub: &str) -> Result<()> {
        if self.meta("hub")?.as_deref() == Some(hub) {
            return Ok(());
        }
        self.clear_all()?;
        self.set_meta("hub", hub)
    }

    /// Empties all cached records, metadata (including `app_id` and
    /// `synced_schema_hash`), and queued changes.
    pub fn clear_all(&self) -> Result<()> {
        self.conn()
            .execute_batch("DELETE FROM records; DELETE FROM meta; DELETE FROM outbox;")
            .map_err(db)
    }

    pub fn list(&self, collection: &str) -> Result<Vec<Record>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT json FROM records WHERE collection = ?1 ORDER BY seq, id")
            .map_err(db)?;
        let rows = stmt
            .query_map([collection], |r| r.get::<_, String>(0))
            .map_err(db)?;
        rows.map(|j| {
            let j = j.map_err(db)?;
            record_of(&serde_json::from_str(&j).map_err(|e| invalid(e.to_string()))?)
        })
        .collect()
    }

    pub fn get(&self, collection: &str, id: &str) -> Result<Option<Record>> {
        let j: Option<String> = self
            .conn()
            .query_row(
                "SELECT json FROM records WHERE collection = ?1 AND id = ?2",
                [collection, id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        j.map(|j| record_of(&serde_json::from_str(&j).map_err(|e| invalid(e.to_string()))?))
            .transpose()
    }

    /// Saves a record as the API returned it (or as changed here).
    pub fn put(&self, v: &Value) -> Result<Record> {
        let r = record_of(v)?;
        self.conn()
            .execute(
                "INSERT INTO records (collection, id, etag, json, seq)
                 VALUES (?1, ?2, ?3, ?4, (SELECT COALESCE(MAX(seq), 0) + 1 FROM records))
                 ON CONFLICT (collection, id) DO UPDATE SET etag = excluded.etag, json = excluded.json",
                params![r.collection, r.id, r.etag, r.json],
            )
            .map_err(db)?;
        Ok(r)
    }

    pub fn remove(&self, collection: &str, id: &str) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM records WHERE collection = ?1 AND id = ?2",
                [collection, id],
            )
            .map_err(db)?;
        Ok(())
    }

    /// Whether a record has changes here still waiting to be sent.
    pub fn has_queued(&self, collection: &str, id: &str) -> Result<bool> {
        self.conn()
            .prepare("SELECT 1 FROM outbox WHERE collection = ?1 AND id = ?2")
            .and_then(|mut s| s.exists([collection, id]))
            .map_err(db)
    }

    pub fn queue(&self, op: &str, collection: &str, id: &str, body: Option<&Value>) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO outbox (op, collection, id, body) VALUES (?1, ?2, ?3, ?4)",
                params![op, collection, id, body.map(|b| b.to_string())],
            )
            .map_err(db)?;
        Ok(())
    }

    pub fn next_queued(&self) -> Result<Option<Queued>> {
        self.conn()
            .query_row(
                "SELECT seq, op, collection, id, body FROM outbox ORDER BY seq LIMIT 1",
                [],
                |r| {
                    let body: Option<String> = r.get(4)?;
                    Ok(Queued {
                        seq: r.get(0)?,
                        op: r.get(1)?,
                        collection: r.get(2)?,
                        id: r.get(3)?,
                        body: body.and_then(|b| serde_json::from_str(&b).ok()),
                    })
                },
            )
            .optional()
            .map_err(db)
    }

    pub fn done(&self, seq: i64) -> Result<()> {
        self.conn()
            .execute("DELETE FROM outbox WHERE seq = ?1", [seq])
            .map_err(db)?;
        Ok(())
    }

    pub fn outbox_len(&self) -> Result<u32> {
        self.conn()
            .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
            .map_err(db)
    }
}

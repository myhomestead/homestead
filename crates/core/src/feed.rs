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
    pub parent: String,
    pub id: String,
    pub path: String,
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
            "SELECT seq, collection, parent, id, path, op, revision, snapshot, time FROM changes
             WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![since, limit], |r| {
            let collection: String = r.get(1)?;
            let parent: String = r.get(2)?;
            let id: String = r.get(3)?;
            let raw_path: String = r.get(4)?;
            let path = if raw_path.is_empty() {
                crate::paths::join_resource_path(
                    &parent,
                    crate::paths::collection_segment(&collection),
                    &id,
                )
            } else {
                raw_path
            };
            let snapshot: String = r.get(7)?;
            Ok(ChangeRow {
                seq: r.get(0)?,
                collection,
                parent,
                id,
                path,
                op: r.get(5)?,
                revision: r.get(6)?,
                snapshot: serde_json::from_str(&snapshot).unwrap_or(Value::Null),
                time: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// A top-level record as it was at `revision`.
    pub fn snapshot_at(&self, collection: &str, id: &str, revision: i64) -> Result<Option<Value>> {
        self.snapshot_at_path(&format!("{collection}/{id}"), revision)
    }

    /// Any record (top-level or nested) as it was at `revision`.
    pub fn snapshot_at_path(&self, path: &str, revision: i64) -> Result<Option<Value>> {
        use rusqlite::OptionalExtension;
        let s: Option<String> = self
            .conn()
            .query_row(
                "SELECT snapshot FROM changes
                 WHERE path = ?1 AND revision = ?2
                   AND seq >= COALESCE(
                       (SELECT MAX(seq) FROM changes WHERE path = ?1 AND op = 'create'),
                       0
                   )
                 ORDER BY seq DESC LIMIT 1",
                params![path, revision],
                |r| r.get(0),
            )
            .optional()?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()))
    }

    /// A top-level record as it was at `revision`, strictly before `before_seq`.
    pub fn snapshot_at_before(
        &self,
        collection: &str,
        id: &str,
        revision: i64,
        before_seq: i64,
    ) -> Result<Option<Value>> {
        self.snapshot_at_path_before(&format!("{collection}/{id}"), revision, before_seq)
    }

    /// Any record as it was at `revision`, strictly before `before_seq` in the
    /// change log. Scopes to the incarnation starting at the latest `create`
    /// at or before `before_seq`, so historical replay stays accurate across
    /// delete/re-create/ID-reuse.
    pub fn snapshot_at_path_before(
        &self,
        path: &str,
        revision: i64,
        before_seq: i64,
    ) -> Result<Option<Value>> {
        use rusqlite::OptionalExtension;
        if revision < 1 {
            return Ok(None);
        }
        let s: Option<String> = self
            .conn()
            .query_row(
                "SELECT snapshot FROM changes
                 WHERE path = ?1 AND revision = ?2
                   AND seq < ?3
                   AND seq >= COALESCE(
                       (SELECT MAX(seq) FROM changes
                        WHERE path = ?1 AND op = 'create' AND seq <= ?3),
                       0
                   )
                 ORDER BY seq DESC LIMIT 1",
                params![path, revision, before_seq],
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Collection, Field, Kind};
    use serde_json::json;

    #[test]
    fn snapshot_at_before_handles_recreate_id_reuse() {
        let store = Store::open_in_memory().unwrap();
        let tasks = Collection {
            name: "tasks".into(),
            parent: None,
            type_name: "task".into(),
            id_prefix: "tk".into(),
            description: String::new(),
            fields: vec![
                Field {
                    name: "title".into(),
                    kind: Kind::String,
                    required: true,
                    description: String::new(),
                    searchable: None,
                },
                Field {
                    name: "list".into(),
                    kind: Kind::String,
                    required: false,
                    description: String::new(),
                    searchable: None,
                },
            ],
            policy: None,
        };
        store.register_collection(&tasks, "test").unwrap();

        // First incarnation of tasks/tk1.
        store
            .create(
                "tasks",
                Some("tk1"),
                json!({"title": "Old", "list": "Chores"}),
                "test",
            )
            .unwrap();
        store
            .update("tasks", "tk1", json!({"list": "Groceries"}), None, "test")
            .unwrap();

        // Force delete collection and recreate it + reuse ID tk1.
        store.delete_collection_force("tasks", true).unwrap();
        store.register_collection(&tasks, "test").unwrap();
        store
            .create(
                "tasks",
                Some("tk1"),
                json!({"title": "New", "list": "Errands"}),
                "test",
            )
            .unwrap();
        store
            .update("tasks", "tk1", json!({"list": "Chores"}), None, "test")
            .unwrap();

        let rows = store.changes_after(0, 50).unwrap();
        let old_update = rows
            .iter()
            .find(|r| r.op == "update" && r.snapshot["title"] == "Old")
            .unwrap();
        let new_create = rows
            .iter()
            .find(|r| r.op == "create" && r.snapshot["title"] == "New")
            .unwrap();
        let new_update = rows
            .iter()
            .find(|r| r.op == "update" && r.snapshot["title"] == "New")
            .unwrap();

        // Replaying old_update still resolves old rev 1 even though a newer create exists!
        let before_old = store
            .snapshot_at_before("tasks", "tk1", old_update.revision - 1, old_update.seq)
            .unwrap()
            .unwrap();
        assert_eq!(before_old["title"], "Old");
        assert_eq!(before_old["list"], "Chores");

        // Replaying new_create has revision 1 -> revision - 1 == 0 -> None.
        assert!(store
            .snapshot_at_before("tasks", "tk1", new_create.revision - 1, new_create.seq)
            .unwrap()
            .is_none());

        // Replaying new_update resolves new rev 1.
        let before_new = store
            .snapshot_at_before("tasks", "tk1", new_update.revision - 1, new_update.seq)
            .unwrap()
            .unwrap();
        assert_eq!(before_new["title"], "New");
        assert_eq!(before_new["list"], "Errands");
    }
}

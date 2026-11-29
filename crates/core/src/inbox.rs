//! Platform-level Universal Household Inbox routing queue and Watched Folder settings.
//!
//! `inbox_items` is an ephemeral platform intake queue (not a hardcoded domain
//! collection). Any installed app can opt in declaratively via `handlers[].inbox`
//! in `manifest.json`, receive routed items, and create real records in its own
//! collections with 1-click Undo tracked via `created_records`.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS inbox_items (
    id              TEXT PRIMARY KEY,
    source          TEXT NOT NULL DEFAULT 'web',
    text            TEXT NOT NULL DEFAULT '',
    blob            TEXT,
    mime_type       TEXT,
    file_name       TEXT,
    hint            TEXT,
    submitted_by    TEXT NOT NULL,
    status          TEXT NOT NULL DEFAULT 'pending',
    routed_app      TEXT,
    routed_handler  TEXT,
    suggested_app   TEXT,
    confidence      REAL,
    reason          TEXT,
    created_records TEXT NOT NULL DEFAULT '[]',
    error           TEXT,
    create_time     TEXT NOT NULL,
    update_time     TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS inbox_items_by_time ON inbox_items (create_time DESC);
CREATE TABLE IF NOT EXISTS inbox_watched_hashes (
    sha256          TEXT PRIMARY KEY,
    file_name       TEXT NOT NULL,
    inbox_id        TEXT NOT NULL,
    create_time     TEXT NOT NULL
);
"#;

const SETTING_INBOX: &str = "inbox_settings";
pub const DEFAULT_AUTO_ROUTE_THRESHOLD: f64 = 0.72;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InboxItem {
    pub path: String,
    pub id: String,
    pub source: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    pub submitted_by: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routed_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routed_handler: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_records: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InboxSettings {
    #[serde(default)]
    pub watched_folder_enabled: bool,
    #[serde(default)]
    pub watched_folder_path: String,
    #[serde(default = "default_threshold")]
    pub auto_route_threshold: f64,
}

fn default_threshold() -> f64 {
    DEFAULT_AUTO_ROUTE_THRESHOLD
}

impl Default for InboxSettings {
    fn default() -> Self {
        Self {
            watched_folder_enabled: false,
            watched_folder_path: String::new(),
            auto_route_threshold: DEFAULT_AUTO_ROUTE_THRESHOLD,
        }
    }
}

pub struct NewInboxItem<'a> {
    pub source: &'a str,
    pub text: &'a str,
    pub blob: Option<&'a str>,
    pub mime_type: Option<&'a str>,
    pub file_name: Option<&'a str>,
    pub hint: Option<&'a str>,
    pub submitted_by: &'a str,
}

#[derive(Debug, Default)]
pub struct InboxUpdate<'a> {
    pub status: &'a str,
    pub routed_app: Option<&'a str>,
    pub routed_handler: Option<&'a str>,
    pub suggested_app: Option<&'a str>,
    pub confidence: Option<f64>,
    pub reason: Option<&'a str>,
    pub created_records: Option<&'a [String]>,
    pub error: Option<&'a str>,
}

fn row_to_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<InboxItem> {
    let id: String = r.get(0)?;
    let created_raw: String = r.get(14)?;
    Ok(InboxItem {
        path: format!("inbox/{id}"),
        id,
        source: r.get(1)?,
        text: r.get(2)?,
        blob: r.get(3)?,
        mime_type: r.get(4)?,
        file_name: r.get(5)?,
        hint: r.get(6)?,
        submitted_by: r.get(7)?,
        status: r.get(8)?,
        routed_app: r.get(9)?,
        routed_handler: r.get(10)?,
        suggested_app: r.get(11)?,
        confidence: r.get(12)?,
        reason: r.get(13)?,
        created_records: serde_json::from_str(&created_raw).unwrap_or_default(),
        error: r.get(15)?,
        create_time: r.get(16)?,
        update_time: r.get(17)?,
    })
}

const SELECT_COLS: &str = "id, source, text, blob, mime_type, file_name, hint, submitted_by, \
    status, routed_app, routed_handler, suggested_app, confidence, reason, created_records, \
    error, create_time, update_time";

impl Store {
    pub fn create_inbox_item(&self, item: &NewInboxItem<'_>) -> Result<InboxItem> {
        let id = ids::generate("ib");
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO inbox_items
                (id, source, text, blob, mime_type, file_name, hint, submitted_by, status, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', ?9, ?9)",
            params![
                id,
                item.source,
                item.text,
                item.blob,
                item.mime_type,
                item.file_name,
                item.hint,
                item.submitted_by,
                now
            ],
        )?;
        self.inbox_item(&id)
    }

    pub fn inbox_item(&self, id: &str) -> Result<InboxItem> {
        let id = id.strip_prefix("inbox/").unwrap_or(id);
        self.conn()
            .query_row(
                &format!("SELECT {SELECT_COLS} FROM inbox_items WHERE id = ?1"),
                params![id],
                row_to_item,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("inbox/{id} not found")))
    }

    pub fn list_inbox_items(&self, status: Option<&str>, limit: usize) -> Result<Vec<InboxItem>> {
        let limit = limit.clamp(1, 200) as i64;
        let conn = self.conn();
        match status.filter(|s| !s.is_empty() && *s != "all") {
            Some(st) => {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {SELECT_COLS} FROM inbox_items WHERE status = ?1 ORDER BY create_time DESC LIMIT ?2"
                ))?;
                let rows = stmt
                    .query_map(params![st, limit], row_to_item)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
            None => {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {SELECT_COLS} FROM inbox_items ORDER BY create_time DESC LIMIT ?1"
                ))?;
                let rows = stmt
                    .query_map(params![limit], row_to_item)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        }
    }

    pub fn update_inbox_item(&self, id: &str, upd: &InboxUpdate<'_>) -> Result<InboxItem> {
        let id = id.strip_prefix("inbox/").unwrap_or(id);
        let existing = self.inbox_item(id)?;
        let created_json = serde_json::to_string(
            upd.created_records
                .unwrap_or(existing.created_records.as_slice()),
        )
        .expect("json");
        self.conn().execute(
            "UPDATE inbox_items
             SET status = ?2, routed_app = ?3, routed_handler = ?4, suggested_app = ?5,
                 confidence = ?6, reason = ?7, created_records = ?8, error = ?9, update_time = ?10
             WHERE id = ?1",
            params![
                id,
                upd.status,
                upd.routed_app,
                upd.routed_handler,
                upd.suggested_app,
                upd.confidence,
                upd.reason,
                created_json,
                upd.error,
                timefmt::now(),
            ],
        )?;
        self.inbox_item(id)
    }

    pub fn inbox_settings(&self) -> Result<InboxSettings> {
        let raw = self.setting(SETTING_INBOX)?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<InboxSettings>(&s).ok())
            .unwrap_or_default())
    }

    pub fn set_inbox_settings(&self, mut settings: InboxSettings) -> Result<InboxSettings> {
        settings.watched_folder_path = settings.watched_folder_path.trim().to_string();
        settings.auto_route_threshold = settings.auto_route_threshold.clamp(0.1, 0.99);
        if settings.watched_folder_enabled && settings.watched_folder_path.is_empty() {
            return Err(Error::invalid(
                "watched_folder_path is required when watched_folder_enabled is true",
            ));
        }
        let json = serde_json::to_string(&settings)
            .map_err(|e| Error::Internal(format!("can't serialize inbox settings: {e}")))?;
        self.put_setting(SETTING_INBOX, &json)?;
        Ok(settings)
    }

    pub fn watched_hash_seen(&self, sha256: &str) -> Result<bool> {
        let found: i64 = self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM inbox_watched_hashes WHERE sha256 = ?1)",
            params![sha256],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }

    pub fn mark_watched_hash(&self, sha256: &str, file_name: &str, inbox_id: &str) -> Result<()> {
        self.conn().execute(
            "INSERT OR IGNORE INTO inbox_watched_hashes (sha256, file_name, inbox_id, create_time)
             VALUES (?1, ?2, ?3, ?4)",
            params![sha256, file_name, inbox_id, timefmt::now()],
        )?;
        Ok(())
    }

    /// Current highest `changes.seq`, used to capture records created during an
    /// inbox handler run so 1-click Undo can soft-delete them cleanly.
    pub fn latest_change_seq(&self) -> Result<i64> {
        let seq: i64 = self.conn().query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM changes",
            [],
            |r| r.get(0),
        )?;
        Ok(seq)
    }

    /// Returns distinct record paths created by `actor` with `changes.seq > since_seq`.
    pub fn records_created_since_seq(&self, actor: &str, since_seq: i64) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT collection || '/' || id
             FROM changes
             WHERE seq > ?1 AND actor = ?2 AND op = 'create'
             ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map(params![since_seq, actor], |r| r.get(0))?
            .collect::<std::result::Result<Vec<String>, _>>()?;
        Ok(rows)
    }
}

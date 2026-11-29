//! The local copy: records, change-feed cursor, queued changes, managed media
//! disk cache, and durable offline upload queue.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use crate::{invalid, HomesteadError, MediaCacheStats, QueuedUpload, Record, Result};

/// Default LRU cap for the local media cache (512 MiB).
pub(crate) const DEFAULT_MEDIA_CACHE_MAX_BYTES: u64 = 512 * 1024 * 1024;
const META_MEDIA_MAX_BYTES: &str = "media_cache_max_bytes";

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
CREATE TABLE IF NOT EXISTS media_cache (
    blob_path      TEXT NOT NULL,
    req_variant    TEXT NOT NULL,
    req_format     TEXT NOT NULL,
    served_variant TEXT NOT NULL,
    content_type   TEXT NOT NULL,
    etag           TEXT NOT NULL,
    size_bytes     INTEGER NOT NULL,
    file_name      TEXT NOT NULL,
    last_used_ms   INTEGER NOT NULL,
    created_ms     INTEGER NOT NULL,
    PRIMARY KEY (blob_path, req_variant, req_format)
);
CREATE INDEX IF NOT EXISTS idx_media_cache_lru
    ON media_cache(last_used_ms, created_ms);
CREATE INDEX IF NOT EXISTS idx_media_cache_blob
    ON media_cache(blob_path);
CREATE TABLE IF NOT EXISTS upload_queue (
    id                TEXT PRIMARY KEY,
    staged_file       TEXT NOT NULL,
    content_type      TEXT NOT NULL,
    size_bytes        INTEGER NOT NULL,
    state             TEXT NOT NULL,
    uploaded_blob     TEXT,
    record_collection TEXT,
    record_id         TEXT,
    record_field      TEXT,
    record_json       TEXT,
    last_error        TEXT,
    attempts          INTEGER NOT NULL DEFAULT 0,
    created_ms        INTEGER NOT NULL,
    updated_ms        INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_upload_queue_state
    ON upload_queue(state, created_ms);
CREATE INDEX IF NOT EXISTS idx_upload_queue_record
    ON upload_queue(record_collection, record_id);
";

/// Monotonic millisecond timestamp so LRU touches within the same millisecond
/// stay strictly ordered.
pub(crate) fn next_ts_ms() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut prev = LAST.load(Ordering::Relaxed);
    loop {
        let next = wall.max(prev + 1);
        match LAST.compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(cur) => prev = cur,
        }
    }
}

/// A queued record change.
pub(crate) struct Queued {
    pub seq: i64,
    pub op: String,
    pub collection: String,
    pub id: String,
    pub body: Option<Value>,
}

/// One row in `media_cache`.
#[derive(Debug, Clone)]
pub(crate) struct MediaCacheRow {
    pub blob_path: String,
    pub req_variant: String,
    pub req_format: String,
    pub served_variant: String,
    pub content_type: String,
    pub etag: String,
    pub size_bytes: u64,
    pub file_name: String,
    pub last_used_ms: i64,
    pub created_ms: i64,
}

/// One row in `upload_queue`.
#[derive(Debug, Clone)]
pub(crate) struct UploadQueueRow {
    pub id: String,
    pub staged_file: String,
    pub content_type: String,
    pub size_bytes: u64,
    pub state: String,
    pub uploaded_blob: Option<String>,
    pub record_collection: Option<String>,
    pub record_id: Option<String>,
    pub record_field: Option<String>,
    pub record_json: Option<String>,
    pub last_error: Option<String>,
    pub attempts: u32,
    pub created_ms: i64,
    pub updated_ms: i64,
}

pub(crate) struct Cache {
    dir: PathBuf,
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

fn media_row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<MediaCacheRow> {
    Ok(MediaCacheRow {
        blob_path: r.get(0)?,
        req_variant: r.get(1)?,
        req_format: r.get(2)?,
        served_variant: r.get(3)?,
        content_type: r.get(4)?,
        etag: r.get(5)?,
        size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
        file_name: r.get(7)?,
        last_used_ms: r.get(8)?,
        created_ms: r.get(9)?,
    })
}

fn upload_row_from(r: &rusqlite::Row<'_>) -> rusqlite::Result<UploadQueueRow> {
    Ok(UploadQueueRow {
        id: r.get(0)?,
        staged_file: r.get(1)?,
        content_type: r.get(2)?,
        size_bytes: r.get::<_, i64>(3)?.max(0) as u64,
        state: r.get(4)?,
        uploaded_blob: r.get(5)?,
        record_collection: r.get(6)?,
        record_id: r.get(7)?,
        record_field: r.get(8)?,
        record_json: r.get(9)?,
        last_error: r.get(10)?,
        attempts: r.get::<_, i64>(11)?.max(0) as u32,
        created_ms: r.get(12)?,
        updated_ms: r.get(13)?,
    })
}

impl Cache {
    pub fn open(dir: &str) -> Result<Cache> {
        let dir_path = PathBuf::from(dir);
        std::fs::create_dir_all(&dir_path)
            .map_err(|e| invalid(format!("can't use {dir} for the local copy: {e}")))?;
        let conn = Connection::open(dir_path.join("homestead-copy.db")).map_err(db)?;
        conn.execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(db)?;
        conn.execute_batch(SCHEMA).map_err(db)?;
        Ok(Cache {
            dir: dir_path,
            conn: Mutex::new(conn),
        })
    }

    pub fn media_dir(&self) -> PathBuf {
        self.dir.join("media")
    }

    pub fn uploads_dir(&self) -> PathBuf {
        self.dir.join("uploads")
    }

    pub fn media_path(&self, file_name: &str) -> PathBuf {
        self.media_dir().join(file_name)
    }

    pub fn upload_path(&self, file_name: &str) -> PathBuf {
        self.uploads_dir().join(file_name)
    }

    pub fn to_queued_upload(&self, row: UploadQueueRow) -> QueuedUpload {
        let staged_file_path = self
            .upload_path(&row.staged_file)
            .to_string_lossy()
            .into_owned();
        QueuedUpload {
            id: row.id,
            staged_file_path,
            content_type: row.content_type,
            size_bytes: row.size_bytes,
            state: row.state,
            uploaded_blob_path: row.uploaded_blob,
            record_collection: row.record_collection,
            record_id: row.record_id,
            record_field: row.record_field,
            attempts: row.attempts,
            last_error: row.last_error,
        }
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

    /// Empties all cached records, metadata, queued changes, cached media files,
    /// and staged offline uploads.
    pub fn clear_all(&self) -> Result<()> {
        self.conn()
            .execute_batch(
                "DELETE FROM records;
                 DELETE FROM meta;
                 DELETE FROM outbox;
                 DELETE FROM media_cache;
                 DELETE FROM upload_queue;",
            )
            .map_err(db)?;
        remove_dir_if_exists(&self.media_dir());
        remove_dir_if_exists(&self.uploads_dir());
        Ok(())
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

    /// Lists every cached record across all collections.
    pub fn all_records(&self) -> Result<Vec<Record>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT json FROM records ORDER BY seq, id")
            .map_err(db)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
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

    /// Whether a record has changes here still waiting to be sent (either in
    /// the record outbox or in the durable upload queue).
    pub fn has_queued(&self, collection: &str, id: &str) -> Result<bool> {
        let conn = self.conn();
        let in_outbox = conn
            .prepare("SELECT 1 FROM outbox WHERE collection = ?1 AND id = ?2")
            .and_then(|mut s| s.exists([collection, id]))
            .map_err(db)?;
        if in_outbox {
            return Ok(true);
        }
        conn.prepare(
            "SELECT 1 FROM upload_queue
             WHERE record_collection = ?1 AND record_id = ?2 AND state != 'failed'",
        )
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

    pub fn remove_outbox_for_record(&self, collection: &str, id: &str) -> Result<()> {
        self.conn()
            .execute(
                "DELETE FROM outbox WHERE collection = ?1 AND id = ?2",
                [collection, id],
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

    // -----------------------------------------------------------------------
    // Managed media cache
    // -----------------------------------------------------------------------

    pub fn media_cache_max_bytes(&self) -> Result<u64> {
        Ok(self
            .meta(META_MEDIA_MAX_BYTES)?
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(DEFAULT_MEDIA_CACHE_MAX_BYTES))
    }

    pub fn set_media_cache_max_bytes(&self, max_bytes: u64) -> Result<()> {
        self.set_meta(META_MEDIA_MAX_BYTES, &max_bytes.to_string())
    }

    pub fn media_cache_stats(&self) -> Result<MediaCacheStats> {
        let max_bytes = self.media_cache_max_bytes()?;
        let (count, total): (u32, i64) = self
            .conn()
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM media_cache",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(db)?;
        Ok(MediaCacheStats {
            entry_count: count,
            total_bytes: total.max(0) as u64,
            max_bytes,
        })
    }

    pub fn get_media(
        &self,
        blob_path: &str,
        req_variant: &str,
        req_format: &str,
    ) -> Result<Option<MediaCacheRow>> {
        self.conn()
            .query_row(
                "SELECT blob_path, req_variant, req_format, served_variant, content_type,
                        etag, size_bytes, file_name, last_used_ms, created_ms
                 FROM media_cache
                 WHERE blob_path = ?1 AND req_variant = ?2 AND req_format = ?3",
                params![blob_path, req_variant, req_format],
                media_row_from,
            )
            .optional()
            .map_err(db)
    }

    pub fn touch_media(&self, blob_path: &str, req_variant: &str, req_format: &str) -> Result<()> {
        let ts = next_ts_ms();
        self.conn()
            .execute(
                "UPDATE media_cache SET last_used_ms = ?4
                 WHERE blob_path = ?1 AND req_variant = ?2 AND req_format = ?3",
                params![blob_path, req_variant, req_format, ts],
            )
            .map_err(db)?;
        Ok(())
    }

    /// Inserts or updates a media cache entry. Returns the previous `file_name`
    /// if it changed so the caller can remove the superseded file on disk.
    pub fn put_media(&self, row: &MediaCacheRow) -> Result<Option<String>> {
        let conn = self.conn();
        let prev_file: Option<String> = conn
            .query_row(
                "SELECT file_name FROM media_cache
                 WHERE blob_path = ?1 AND req_variant = ?2 AND req_format = ?3",
                params![row.blob_path, row.req_variant, row.req_format],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        conn.execute(
            "INSERT INTO media_cache (
                 blob_path, req_variant, req_format, served_variant, content_type,
                 etag, size_bytes, file_name, last_used_ms, created_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (blob_path, req_variant, req_format) DO UPDATE SET
                 served_variant = excluded.served_variant,
                 content_type   = excluded.content_type,
                 etag           = excluded.etag,
                 size_bytes     = excluded.size_bytes,
                 file_name      = excluded.file_name,
                 last_used_ms   = excluded.last_used_ms",
            params![
                row.blob_path,
                row.req_variant,
                row.req_format,
                row.served_variant,
                row.content_type,
                row.etag,
                row.size_bytes as i64,
                row.file_name,
                row.last_used_ms,
                row.created_ms,
            ],
        )
        .map_err(db)?;
        Ok(prev_file.filter(|old| old != &row.file_name))
    }

    pub fn list_all_media(&self) -> Result<Vec<MediaCacheRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT blob_path, req_variant, req_format, served_variant, content_type,
                        etag, size_bytes, file_name, last_used_ms, created_ms
                 FROM media_cache
                 ORDER BY last_used_ms ASC, created_ms ASC",
            )
            .map_err(db)?;
        let rows = stmt.query_map([], media_row_from).map_err(db)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(db)
    }

    pub fn delete_media_key(
        &self,
        blob_path: &str,
        req_variant: &str,
        req_format: &str,
    ) -> Result<Option<MediaCacheRow>> {
        let removed = {
            let conn = self.conn();
            let row = conn
                .query_row(
                    "SELECT blob_path, req_variant, req_format, served_variant, content_type,
                            etag, size_bytes, file_name, last_used_ms, created_ms
                     FROM media_cache
                     WHERE blob_path = ?1 AND req_variant = ?2 AND req_format = ?3",
                    params![blob_path, req_variant, req_format],
                    media_row_from,
                )
                .optional()
                .map_err(db)?;
            if row.is_some() {
                conn.execute(
                    "DELETE FROM media_cache
                     WHERE blob_path = ?1 AND req_variant = ?2 AND req_format = ?3",
                    params![blob_path, req_variant, req_format],
                )
                .map_err(db)?;
            }
            row
        };
        if let Some(ref r) = removed {
            let _ = std::fs::remove_file(self.media_path(&r.file_name));
        }
        Ok(removed)
    }

    pub fn delete_media_for_blob(&self, blob_path: &str) -> Result<Vec<MediaCacheRow>> {
        let removed = {
            let conn = self.conn();
            let mut stmt = conn
                .prepare(
                    "SELECT blob_path, req_variant, req_format, served_variant, content_type,
                            etag, size_bytes, file_name, last_used_ms, created_ms
                     FROM media_cache WHERE blob_path = ?1",
                )
                .map_err(db)?;
            let rows = stmt
                .query_map([blob_path], media_row_from)
                .map_err(db)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db)?;
            if !rows.is_empty() {
                conn.execute("DELETE FROM media_cache WHERE blob_path = ?1", [blob_path])
                    .map_err(db)?;
            }
            rows
        };
        for r in &removed {
            let _ = std::fs::remove_file(self.media_path(&r.file_name));
        }
        Ok(removed)
    }

    pub fn clear_media_cache(&self) -> Result<()> {
        self.conn()
            .execute("DELETE FROM media_cache", [])
            .map_err(db)?;
        remove_dir_if_exists(&self.media_dir());
        Ok(())
    }

    /// Evicts least-recently-used media cache entries until total size is at
    /// most `max_bytes` (when `max_bytes > 0`), skipping `protect` so a freshly
    /// fetched file is never deleted before being returned to the caller.
    pub fn evict_media_lru(
        &self,
        protect: Option<(&str, &str, &str)>,
    ) -> Result<(u32, u64)> {
        let max_bytes = self.media_cache_max_bytes()?;
        if max_bytes == 0 {
            return Ok((0, 0));
        }
        let rows = self.list_all_media()?;
        let mut total: u64 = rows.iter().map(|r| r.size_bytes).sum();
        if total <= max_bytes {
            return Ok((0, 0));
        }
        let mut removed_count: u32 = 0;
        let mut bytes_freed: u64 = 0;
        for row in rows {
            if total <= max_bytes {
                break;
            }
            if let Some((pb, pv, pf)) = protect {
                if row.blob_path == pb && row.req_variant == pv && row.req_format == pf {
                    continue;
                }
            }
            if let Some(deleted) =
                self.delete_media_key(&row.blob_path, &row.req_variant, &row.req_format)?
            {
                total = total.saturating_sub(deleted.size_bytes);
                removed_count += 1;
                bytes_freed = bytes_freed.saturating_add(deleted.size_bytes);
            }
        }
        Ok((removed_count, bytes_freed))
    }

    /// Removes untracked files left inside `media/` (skipping active `.tmp`
    /// download staging files).
    pub fn remove_orphan_media_files(&self) -> Result<u64> {
        let dir = self.media_dir();
        if !dir.is_dir() {
            return Ok(0);
        }
        let tracked: HashSet<String> = self
            .list_all_media()?
            .into_iter()
            .map(|r| r.file_name)
            .collect();
        let mut freed: u64 = 0;
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with(".homestead-") && name.ends_with(".tmp") {
                    continue;
                }
                if !tracked.contains(&name) {
                    let path = entry.path();
                    if let Ok(meta) = std::fs::metadata(&path) {
                        if meta.is_file() && std::fs::remove_file(&path).is_ok() {
                            freed = freed.saturating_add(meta.len());
                        }
                    }
                }
            }
        }
        Ok(freed)
    }

    // -----------------------------------------------------------------------
    // Durable offline upload queue
    // -----------------------------------------------------------------------

    pub fn insert_upload(&self, row: &UploadQueueRow) -> Result<()> {
        self.conn()
            .execute(
                "INSERT INTO upload_queue (
                     id, staged_file, content_type, size_bytes, state, uploaded_blob,
                     record_collection, record_id, record_field, record_json,
                     last_error, attempts, created_ms, updated_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                params![
                    row.id,
                    row.staged_file,
                    row.content_type,
                    row.size_bytes as i64,
                    row.state,
                    row.uploaded_blob,
                    row.record_collection,
                    row.record_id,
                    row.record_field,
                    row.record_json,
                    row.last_error,
                    row.attempts as i64,
                    row.created_ms,
                    row.updated_ms,
                ],
            )
            .map_err(db)?;
        Ok(())
    }

    pub fn get_upload(&self, id: &str) -> Result<Option<UploadQueueRow>> {
        self.conn()
            .query_row(
                "SELECT id, staged_file, content_type, size_bytes, state, uploaded_blob,
                        record_collection, record_id, record_field, record_json,
                        last_error, attempts, created_ms, updated_ms
                 FROM upload_queue WHERE id = ?1",
                [id],
                upload_row_from,
            )
            .optional()
            .map_err(db)
    }

    pub fn list_uploads(&self) -> Result<Vec<UploadQueueRow>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT id, staged_file, content_type, size_bytes, state, uploaded_blob,
                        record_collection, record_id, record_field, record_json,
                        last_error, attempts, created_ms, updated_ms
                 FROM upload_queue
                 ORDER BY created_ms ASC, id ASC",
            )
            .map_err(db)?;
        let rows = stmt.query_map([], upload_row_from).map_err(db)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(db)
    }

    pub fn next_runnable_upload(&self) -> Result<Option<UploadQueueRow>> {
        self.conn()
            .query_row(
                "SELECT id, staged_file, content_type, size_bytes, state, uploaded_blob,
                        record_collection, record_id, record_field, record_json,
                        last_error, attempts, created_ms, updated_ms
                 FROM upload_queue
                 WHERE state IN ('pending', 'uploading', 'uploaded')
                 ORDER BY created_ms ASC, id ASC
                 LIMIT 1",
                [],
                upload_row_from,
            )
            .optional()
            .map_err(db)
    }

    pub fn mark_upload_state(
        &self,
        id: &str,
        state: &str,
        uploaded_blob: Option<&str>,
        last_error: Option<&str>,
        increment_attempts: bool,
    ) -> Result<()> {
        let ts = next_ts_ms();
        let inc: i64 = if increment_attempts { 1 } else { 0 };
        self.conn()
            .execute(
                "UPDATE upload_queue
                 SET state = ?2,
                     uploaded_blob = COALESCE(?3, uploaded_blob),
                     last_error = ?4,
                     attempts = attempts + ?5,
                     updated_ms = ?6
                 WHERE id = ?1",
                params![id, state, uploaded_blob, last_error, inc, ts],
            )
            .map_err(db)?;
        Ok(())
    }

    /// Removes an upload row and deletes its staged file (if `delete_file` is true).
    pub fn delete_upload(&self, id: &str, delete_file: bool) -> Result<Option<UploadQueueRow>> {
        let row = {
            let conn = self.conn();
            let found = conn
                .query_row(
                    "SELECT id, staged_file, content_type, size_bytes, state, uploaded_blob,
                            record_collection, record_id, record_field, record_json,
                            last_error, attempts, created_ms, updated_ms
                     FROM upload_queue WHERE id = ?1",
                    [id],
                    upload_row_from,
                )
                .optional()
                .map_err(db)?;
            if found.is_some() {
                conn.execute("DELETE FROM upload_queue WHERE id = ?1", [id])
                    .map_err(db)?;
            }
            found
        };
        if delete_file {
            if let Some(ref r) = row {
                let _ = std::fs::remove_file(self.upload_path(&r.staged_file));
            }
        }
        Ok(row)
    }

    pub fn find_upload_for_record(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<Option<UploadQueueRow>> {
        self.conn()
            .query_row(
                "SELECT id, staged_file, content_type, size_bytes, state, uploaded_blob,
                        record_collection, record_id, record_field, record_json,
                        last_error, attempts, created_ms, updated_ms
                 FROM upload_queue
                 WHERE record_collection = ?1 AND record_id = ?2
                 ORDER BY created_ms ASC
                 LIMIT 1",
                [collection, id],
                upload_row_from,
            )
            .optional()
            .map_err(db)
    }

    pub fn active_upload_len(&self) -> Result<u32> {
        self.conn()
            .query_row(
                "SELECT COUNT(*) FROM upload_queue WHERE state != 'failed'",
                [],
                |r| r.get(0),
            )
            .map_err(db)
    }

    pub fn upload_referenced_blobs(&self) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT uploaded_blob FROM upload_queue WHERE uploaded_blob IS NOT NULL")
            .map_err(db)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db)?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(db)
    }
}

fn remove_dir_if_exists(path: &Path) {
    if path.exists() {
        let _ = std::fs::remove_dir_all(path);
    }
}

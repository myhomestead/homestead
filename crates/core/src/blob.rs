//! Uploaded files: photos, PDFs, anything an app stores.
//!
//! Files live on disk beside the database, named by their SHA-256 hash, so
//! the same file uploaded twice is stored once. Records point at them by
//! path, such as `"blob": "blobs/b3f9…"`. Each blob has an owner, like a
//! record, and the same visibility rules apply.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::schema;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS blobs (
    id           TEXT PRIMARY KEY,
    sha256       TEXT NOT NULL,
    size_bytes   INTEGER NOT NULL,
    content_type TEXT NOT NULL,
    owner        TEXT NOT NULL,
    creator      TEXT NOT NULL,
    create_time  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS blobs_by_hash ON blobs (sha256);
CREATE TABLE IF NOT EXISTS blob_derived (
    sha256                TEXT PRIMARY KEY,
    extracted_text        TEXT,
    page_count            INTEGER,
    normalized_image_blob TEXT,
    thumbnail_blob        TEXT,
    ocr_engine            TEXT NOT NULL DEFAULT 'none',
    status                TEXT NOT NULL DEFAULT 'ok',
    update_time           TEXT NOT NULL
);
"#;

/// The largest file the hub accepts, in bytes.
pub const MAX_BLOB_BYTES: usize = 200 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Blob {
    pub path: String,
    pub id: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub content_type: String,
    pub owner: String,
    #[serde(skip)]
    pub creator: String,
    pub create_time: String,
}

/// Cached hub-side preprocessing output keyed by content `sha256`.
#[derive(Debug, Clone, Serialize, serde::Deserialize, PartialEq, Default)]
pub struct BlobDerived {
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_image_blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_blob: Option<String>,
    #[serde(default)]
    pub ocr_engine: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub update_time: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_content_type(ct: &str) -> bool {
    let Some((kind, sub)) = ct.split_once('/') else {
        return false;
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    };
    ct.len() <= 100 && ok(kind) && ok(sub)
}

impl Store {
    fn blob_file(&self, sha256: &str) -> PathBuf {
        self.blob_dir.join(&sha256[..2]).join(sha256)
    }

    /// Allocates a unique temporary file path inside `<blob_dir>/.tmp` on the
    /// same filesystem as the blob store, so committing via rename is atomic.
    pub fn blob_temp_path(&self) -> Result<PathBuf> {
        let dir = self.blob_dir.join(".tmp");
        std::fs::create_dir_all(&dir).map_err(|e| Error::Internal(e.to_string()))?;
        Ok(dir.join(format!(".upload-{}.tmp", ids::random(12))))
    }

    /// Commits a blob that has already been streamed to `temp_path` with its
    /// computed `sha256` and `size_bytes`. Always consumes or removes `temp_path`.
    pub fn commit_temp_blob(
        &self,
        temp_path: &Path,
        sha256: &str,
        size_bytes: u64,
        content_type: &str,
        owner: &str,
        creator: &str,
    ) -> Result<Blob> {
        let cleanup = || {
            let _ = std::fs::remove_file(temp_path);
        };
        if size_bytes == 0 {
            cleanup();
            return Err(Error::invalid("the upload is empty"));
        }
        if size_bytes > MAX_BLOB_BYTES as u64 {
            cleanup();
            return Err(Error::invalid(format!(
                "files can be at most {} MB",
                MAX_BLOB_BYTES / (1024 * 1024)
            )));
        }
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            cleanup();
            return Err(Error::Internal("invalid blob sha256".into()));
        }
        let content_type = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let content_type = if valid_content_type(&content_type) {
            content_type
        } else {
            "application/octet-stream".to_string()
        };
        if let Err(e) = schema::validate_owner(owner) {
            cleanup();
            return Err(e);
        }

        if let Some(existing) = self.find_blob(sha256, owner, creator)? {
            cleanup();
            return Ok(existing);
        }

        let file = self.blob_file(sha256);
        if !file.exists() {
            let dir = file.parent().expect("blob folder");
            if let Err(e) = std::fs::create_dir_all(dir) {
                cleanup();
                return Err(Error::Internal(e.to_string()));
            }
            if let Err(e) = std::fs::rename(temp_path, &file) {
                // Cross-device fallback (shouldn't happen with blob_temp_path)
                if std::fs::copy(temp_path, &file).is_err() {
                    cleanup();
                    return Err(Error::Internal(e.to_string()));
                }
                cleanup();
            }
        } else {
            cleanup();
        }

        let id = format!("b{}", &sha256[..24]) + &ids::random(4);
        let blob = Blob {
            path: format!("blobs/{id}"),
            id,
            sha256: sha256.to_string(),
            size_bytes: size_bytes as i64,
            content_type,
            owner: owner.to_string(),
            creator: creator.to_string(),
            create_time: timefmt::now(),
        };
        self.conn().execute(
            "INSERT INTO blobs (id, sha256, size_bytes, content_type, owner, creator, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                blob.id,
                blob.sha256,
                blob.size_bytes,
                blob.content_type,
                blob.owner,
                blob.creator,
                blob.create_time
            ],
        )?;
        Ok(blob)
    }

    /// Streams a file directly to disk without buffering the entire payload in
    /// memory, deduplicating by SHA-256.
    pub fn put_blob_from_reader<R: Read>(
        &self,
        mut reader: R,
        content_type: &str,
        owner: &str,
        creator: &str,
    ) -> Result<Blob> {
        schema::validate_owner(owner)?;
        let tmp = self.blob_temp_path()?;
        let mut out =
            std::fs::File::create(&tmp).map_err(|e| Error::Internal(e.to_string()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    drop(out);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(Error::Internal(e.to_string()));
                }
            };
            total += n as u64;
            if total > MAX_BLOB_BYTES as u64 {
                drop(out);
                let _ = std::fs::remove_file(&tmp);
                return Err(Error::invalid(format!(
                    "files can be at most {} MB",
                    MAX_BLOB_BYTES / (1024 * 1024)
                )));
            }
            hasher.update(&buf[..n]);
            if let Err(e) = out.write_all(&buf[..n]) {
                drop(out);
                let _ = std::fs::remove_file(&tmp);
                return Err(Error::Internal(e.to_string()));
            }
        }
        if let Err(e) = out.sync_all() {
            drop(out);
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Internal(e.to_string()));
        }
        drop(out);
        let sha256 = hex(&hasher.finalize());
        self.commit_temp_blob(&tmp, &sha256, total, content_type, owner, creator)
    }

    /// Stores a file. The same bytes with the same owner give back the
    /// existing blob, so retried uploads don't pile up.
    pub fn put_blob(
        &self,
        bytes: &[u8],
        content_type: &str,
        owner: &str,
        creator: &str,
    ) -> Result<Blob> {
        if bytes.len() > MAX_BLOB_BYTES {
            return Err(Error::invalid(format!(
                "files can be at most {} MB",
                MAX_BLOB_BYTES / (1024 * 1024)
            )));
        }
        if bytes.is_empty() {
            return Err(Error::invalid("the upload is empty"));
        }
        self.put_blob_from_reader(bytes, content_type, owner, creator)
    }

    /// Returns metadata and the verified on-disk file path for `id`.
    pub fn blob_file_path(&self, id: &str) -> Result<(Blob, PathBuf)> {
        let blob = self.blob(id)?;
        let path = self.blob_file(&blob.sha256);
        if !path.is_file() {
            return Err(Error::Internal(format!("file for blobs/{id} is missing")));
        }
        Ok((blob, path))
    }

    fn find_blob(&self, sha256: &str, owner: &str, creator: &str) -> Result<Option<Blob>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, sha256, size_bytes, content_type, owner, creator, create_time FROM blobs
                 WHERE sha256 = ?1 AND owner = ?2 AND creator = ?3",
                params![sha256, owner, creator],
                row_to_blob,
            )
            .optional()?)
    }

    pub fn blob(&self, id: &str) -> Result<Blob> {
        self.conn()
            .query_row(
                "SELECT id, sha256, size_bytes, content_type, owner, creator, create_time FROM blobs WHERE id = ?1",
                params![id],
                row_to_blob,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("blobs/{id} not found")))
    }

    /// Blobs with one of `owners` (all when `None`), newest first.
    pub fn blobs(&self, owners: Option<&[String]>, limit: i64) -> Result<Vec<Blob>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, sha256, size_bytes, content_type, owner, creator, create_time FROM blobs
             ORDER BY create_time DESC, id LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 1000)], row_to_blob)?;
        let all: Vec<Blob> = rows.collect::<std::result::Result<_, _>>()?;
        Ok(all
            .into_iter()
            .filter(|b| owners.is_none_or(|o| o.contains(&b.owner)))
            .collect())
    }

    pub fn read_blob(&self, id: &str) -> Result<(Blob, Vec<u8>)> {
        let blob = self.blob(id)?;
        let bytes = std::fs::read(self.blob_file(&blob.sha256))
            .map_err(|e| Error::Internal(format!("file for blobs/{id} is missing: {e}")))?;
        Ok((blob, bytes))
    }

    pub fn blob_bytes(&self, id: &str) -> Result<Vec<u8>> {
        let (_, bytes) = self.read_blob(id)?;
        Ok(bytes)
    }

    pub fn get_blob_derived(&self, sha256: &str) -> Result<Option<BlobDerived>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT sha256, extracted_text, page_count, normalized_image_blob, thumbnail_blob, ocr_engine, status, update_time
             FROM blob_derived WHERE sha256 = ?1",
            params![sha256],
            |r| {
                let pc: Option<i64> = r.get(2)?;
                Ok(BlobDerived {
                    sha256: r.get(0)?,
                    extracted_text: r.get(1)?,
                    page_count: pc.and_then(|v| u32::try_from(v).ok()),
                    normalized_image_blob: r.get(3)?,
                    thumbnail_blob: r.get(4)?,
                    ocr_engine: r.get(5)?,
                    status: r.get(6)?,
                    update_time: r.get(7)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn put_blob_derived(&self, derived: &BlobDerived) -> Result<()> {
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO blob_derived (
                sha256, extracted_text, page_count, normalized_image_blob,
                thumbnail_blob, ocr_engine, status, update_time
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(sha256) DO UPDATE SET
                extracted_text = excluded.extracted_text,
                page_count = excluded.page_count,
                normalized_image_blob = excluded.normalized_image_blob,
                thumbnail_blob = excluded.thumbnail_blob,
                ocr_engine = excluded.ocr_engine,
                status = excluded.status,
                update_time = excluded.update_time",
            params![
                &derived.sha256,
                &derived.extracted_text,
                derived.page_count.map(i64::from),
                &derived.normalized_image_blob,
                &derived.thumbnail_blob,
                &derived.ocr_engine,
                if derived.status.is_empty() { "ok" } else { &derived.status },
                &now
            ],
        )?;
        Ok(())
    }

    /// Deletes a blob row inside an active SQLite transaction.
    /// Returns `Some(sha256)` when no remaining blob references that hash so the
    /// caller can unlink the on-disk file **after** committing the transaction.
    pub(crate) fn delete_blob_on_tx(
        conn: &rusqlite::Connection,
        id: &str,
    ) -> Result<(Blob, Option<String>)> {
        let blob: Blob = conn
            .query_row(
                "SELECT id, sha256, size_bytes, content_type, owner, creator, create_time
                 FROM blobs WHERE id = ?1",
                params![id],
                row_to_blob,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("blobs/{id} not found")))?;
        conn.execute("DELETE FROM blobs WHERE id = ?1", params![id])?;
        crate::grants::delete_grants_for_resource_conn(conn, &blob.path)?;
        let others: i64 = conn.query_row(
            "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
            params![blob.sha256],
            |r| r.get(0),
        )?;
        let unlink_sha = (others == 0).then(|| blob.sha256.clone());
        Ok((blob, unlink_sha))
    }

    pub(crate) fn remove_blob_file_if_unreferenced(&self, sha256: &str) {
        let _ = std::fs::remove_file(self.blob_file(sha256));
    }

    /// Deletes a blob. The file goes too once no other blob shares it.
    pub fn delete_blob(&self, id: &str) -> Result<()> {
        let blob = self.blob(id)?;
        let conn = self.conn();
        conn.execute("DELETE FROM blobs WHERE id = ?1", params![id])?;
        crate::grants::delete_grants_for_resource_conn(&conn, &blob.path)?;
        let others: i64 = conn.query_row(
            "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
            params![blob.sha256],
            |r| r.get(0),
        )?;
        if others == 0 {
            let _ = std::fs::remove_file(self.blob_file(&blob.sha256));
        }
        Ok(())
    }
}

fn row_to_blob(r: &rusqlite::Row<'_>) -> rusqlite::Result<Blob> {
    let id: String = r.get(0)?;
    Ok(Blob {
        path: format!("blobs/{id}"),
        id,
        sha256: r.get(1)?,
        size_bytes: r.get(2)?,
        content_type: r.get(3)?,
        owner: r.get(4)?,
        creator: r.get(5)?,
        create_time: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_dedupes_reads_and_deletes() {
        let store = Store::open_in_memory().unwrap();
        let a = store
            .put_blob(b"hello", "text/plain; charset=utf-8", "household", "apps/x")
            .unwrap();
        assert_eq!(a.content_type, "text/plain");
        assert_eq!(a.size_bytes, 5);
        ids::validate(&a.id).unwrap();
        let again = store
            .put_blob(b"hello", "text/plain", "household", "apps/x")
            .unwrap();
        assert_eq!(a.id, again.id);
        assert_eq!(store.read_blob(&a.id).unwrap().1, b"hello");
        store.delete_blob(&a.id).unwrap();
        assert!(store.blob(&a.id).is_err());
    }

    #[test]
    fn odd_content_types_become_octet_stream() {
        let store = Store::open_in_memory().unwrap();
        let b = store.put_blob(b"x", "<script>", "household", "a").unwrap();
        assert_eq!(b.content_type, "application/octet-stream");
    }

    #[test]
    fn files_support_multi_owner_and_reject_invalid_owner() {
        let store = Store::open_in_memory().unwrap();
        store.put_blob(b"1", "image/png", "household", "a").unwrap();
        store
            .put_blob(b"2", "image/png", "superusers/alex", "a")
            .unwrap();
        assert!(store.put_blob(b"3", "image/png", "alex", "a").is_err());
        let only = vec!["household".to_string()];
        assert_eq!(store.blobs(Some(&only), 10).unwrap().len(), 1);
    }
}

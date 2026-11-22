//! Uploaded files: photos, PDFs, anything an app stores.
//!
//! Files live on disk beside the database, named by their SHA-256 hash, so
//! the same file uploaded twice is stored once. Records point at them by
//! path, such as `"blob": "blobs/b3f9…"`. Each blob has an owner, like a
//! record, and the same visibility rules apply.

use std::io::Write;
use std::path::PathBuf;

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
    pub create_time: String,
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
        schema::validate_owner(owner)?;
        let sha256 = hex(&Sha256::digest(bytes));

        if let Some(existing) = self.find_blob(&sha256, owner)? {
            return Ok(existing);
        }

        let file = self.blob_file(&sha256);
        if !file.exists() {
            let dir = file.parent().expect("blob folder");
            std::fs::create_dir_all(dir).map_err(|e| Error::Internal(e.to_string()))?;
            let tmp = dir.join(format!(".{}.tmp", ids::random(8)));
            let mut out =
                std::fs::File::create(&tmp).map_err(|e| Error::Internal(e.to_string()))?;
            out.write_all(bytes)
                .and_then(|_| out.sync_all())
                .map_err(|e| Error::Internal(e.to_string()))?;
            std::fs::rename(&tmp, &file).map_err(|e| Error::Internal(e.to_string()))?;
        }

        let blob = Blob {
            id: format!("b{}", &sha256[..24]) + &ids::random(4),
            path: String::new(),
            sha256,
            size_bytes: bytes.len() as i64,
            content_type,
            owner: owner.to_string(),
            create_time: timefmt::now(),
        };
        let blob = Blob {
            path: format!("blobs/{}", blob.id),
            ..blob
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
                creator,
                blob.create_time
            ],
        )?;
        Ok(blob)
    }

    fn find_blob(&self, sha256: &str, owner: &str) -> Result<Option<Blob>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, sha256, size_bytes, content_type, owner, create_time FROM blobs
                 WHERE sha256 = ?1 AND owner = ?2",
                params![sha256, owner],
                row_to_blob,
            )
            .optional()?)
    }

    pub fn blob(&self, id: &str) -> Result<Blob> {
        self.conn()
            .query_row(
                "SELECT id, sha256, size_bytes, content_type, owner, create_time FROM blobs WHERE id = ?1",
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
            "SELECT id, sha256, size_bytes, content_type, owner, create_time FROM blobs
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

    /// Deletes a blob. The file goes too once no other blob shares it.
    pub fn delete_blob(&self, id: &str) -> Result<()> {
        let blob = self.blob(id)?;
        let conn = self.conn();
        conn.execute("DELETE FROM blobs WHERE id = ?1", params![id])?;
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
        create_time: r.get(5)?,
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
        let theirs = store
            .put_blob(b"hello", "text/plain", "people/alex", "apps/x")
            .unwrap();
        assert_ne!(a.id, theirs.id);

        assert_eq!(store.read_blob(&a.id).unwrap().1, b"hello");
        store.delete_blob(&a.id).unwrap();
        assert_eq!(
            store.read_blob(&theirs.id).unwrap().1,
            b"hello",
            "shared file stays"
        );
        store.delete_blob(&theirs.id).unwrap();
        assert!(store.blob(&theirs.id).is_err());
    }

    #[test]
    fn odd_content_types_become_octet_stream() {
        let store = Store::open_in_memory().unwrap();
        let b = store.put_blob(b"x", "<script>", "household", "a").unwrap();
        assert_eq!(b.content_type, "application/octet-stream");
    }

    #[test]
    fn filters_by_owner() {
        let store = Store::open_in_memory().unwrap();
        store.put_blob(b"1", "image/png", "household", "a").unwrap();
        store
            .put_blob(b"2", "image/png", "people/alex", "a")
            .unwrap();
        let only = vec!["household".to_string()];
        assert_eq!(store.blobs(Some(&only), 10).unwrap().len(), 1);
        assert_eq!(store.blobs(None, 10).unwrap().len(), 2);
    }
}

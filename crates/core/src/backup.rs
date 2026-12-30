//! Encrypted backups, deduplicated photo-scale repositories, restore, and the
//! admin's recovery key.
//!
//! - The **recovery key** is shown to the admin once, to write down. It
//!   signs them back in if every device is lost, and it is the only way to
//!   open a backup. The hub keeps only an Argon2 hash of it.
//! - Backups are encrypted with a random **data key** the hub keeps, so it
//!   can back up on its own. Each backup carries that data key wrapped with
//!   a key derived from the recovery key, so a backup can be opened on a
//!   new computer with the recovery key and nothing else.
//!
//! ## Formats
//!
//! - **Format 1 (`HSBK1\n`, `header.format = 1`):** portable self-contained
//!   single-file archive containing `homestead.db` and every file inline.
//!   Used for portable downloads (`GET /v1/backups/{name}:download`) and
//!   legacy backups.
//! - **Format 2 (`HSBK1\n`, `header.format = 2`):** deduplicated repository
//!   snapshot. Each daily `.hsbackup` file holds only the encrypted
//!   `manifest.json` + `homestead.db`, while each unique file blob is
//!   encrypted **once** into `<backup_dir>/blobs/<2-hex>/<blob_id>.hsblob`
//!   (`HSBL2\n`) where `blob_id = HMAC-SHA256(data_key, ...)` (so no content
//!   hashes leak to cloud folders). When `blob_mode = "db_only"`, snapshots
//!   omit external blobs entirely for tight cloud quotas.
//!
//! Each chunk's nonce is the file header's 16-byte prefix plus a counter, with
//! the top bit set on the last chunk, and the raw header bytes are
//! authenticated as AAD on every chunk. So chunks can't be reordered, dropped
//! or tampered with without verification/restore failing.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::store::Store;
use crate::{timefmt, Error, Result};

const MAGIC: &[u8] = b"HSBK1\n";
const BLOB_MAGIC: &[u8] = b"HSBL2\n";
const CHUNK: usize = 1 << 20;
const MAX_HEADER: usize = 64 * 1024;
const MAX_MANIFEST_BYTES: usize = 64 * 1024 * 1024;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn crypto(e: impl std::fmt::Display) -> Error {
    Error::Internal(format!("encryption: {e}"))
}

fn io(e: std::io::Error) -> Error {
    Error::Internal(format!("backup file: {e}"))
}

/// RFC 2104 HMAC-SHA256 using `sha2::Sha256`.
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let h = Sha256::digest(key);
        k_block[..32].copy_from_slice(&h);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn backup_blob_id(data_key: &[u8; 32], rel_path: &str, sha256_hex: &str) -> String {
    let mac = hmac_sha256(
        data_key,
        format!("homestead-backup-blob-v2:{rel_path}:{sha256_hex}").as_bytes(),
    );
    hex(&mac)
}

fn is_valid_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn repo_blob_path(backup_dir: &Path, blob_id: &str) -> PathBuf {
    let prefix = if blob_id.len() >= 2 { &blob_id[..2] } else { "00" };
    backup_dir
        .join("blobs")
        .join(prefix)
        .join(format!("{blob_id}.hsblob"))
}

/// Argon2id settings for deriving keys from the recovery key.
fn argon() -> Argon2<'static> {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(19 * 1024, 2, 1, Some(32)).expect("params"),
    )
}

/// `ABCD-EFGH-…`: 160 random bits in 8 groups of Crockford base32, which
/// avoids letters people misread.
fn new_recovery_key() -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut bytes = [0u8; 20];
    rand::thread_rng().fill_bytes(&mut bytes);
    let mut bits = 0u64;
    let mut n = 0;
    let mut out = String::new();
    for b in bytes {
        bits = (bits << 8) | b as u64;
        n += 8;
        while n >= 5 {
            n -= 5;
            out.push(ALPHABET[((bits >> n) & 31) as usize] as char);
        }
    }
    out.as_bytes()
        .chunks(4)
        .map(|c| std::str::from_utf8(c).expect("ascii"))
        .collect::<Vec<_>>()
        .join("-")
}

/// Forgives case, spaces, dashes and look-alike letters.
pub fn normalize(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

fn kek(recovery: &str, salt: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0u8; 32];
    argon()
        .hash_password_into(normalize(recovery).as_bytes(), salt, &mut out)
        .map_err(crypto)?;
    Ok(out)
}

/// The data key, sealed with the recovery key: salt(16) | nonce(24) | ciphertext.
fn wrap(data_key: &[u8; 32], recovery: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce);
    let cipher = XChaCha20Poly1305::new(&kek(recovery, &salt)?.into());
    let ct = cipher
        .encrypt(XNonce::from_slice(&nonce), data_key.as_slice())
        .map_err(crypto)?;
    Ok(b64().encode([salt.as_slice(), &nonce, &ct].concat()))
}

fn unwrap(wrapped: &str, recovery: &str) -> Result<[u8; 32]> {
    let raw = b64().decode(wrapped).map_err(crypto)?;
    if raw.len() < 40 {
        return Err(Error::invalid("this backup's key is damaged"));
    }
    let cipher = XChaCha20Poly1305::new(&kek(recovery, &raw[..16])?.into());
    let key = cipher
        .decrypt(XNonce::from_slice(&raw[16..40]), &raw[40..])
        .map_err(|_| {
            Error::PermissionDenied("that recovery key doesn't open this backup".into())
        })?;
    key.try_into()
        .map_err(|_| Error::invalid("this backup's key is damaged"))
}

/// How blobs are handled by scheduled and manual folder backups.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupBlobMode {
    /// Store each unique blob encrypted once in `<backup_dir>/blobs/` and write
    /// small daily snapshots referencing them (default).
    #[default]
    Deduplicated,
    /// Back up only the encrypted SQLite database (no media blobs) for tight
    /// cloud-storage quotas.
    DbOnly,
}

impl BackupBlobMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deduplicated => "deduplicated",
            Self::DbOnly => "db_only",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deduplicated" => Ok(Self::Deduplicated),
            "db_only" => Ok(Self::DbOnly),
            other => Err(Error::invalid(format!(
                "blob_mode must be \"deduplicated\" or \"db_only\" (got \"{other}\")"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    pub create_time: String,
    pub homestead: Option<String>,
    /// The data key, wrapped with the recovery key.
    pub wrapped_key: String,
    pub nonce_prefix: String,
    /// Format 2 only: `"deduplicated"` or `"db_only"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_mode: Option<String>,
    /// Format 2 only: number of blobs referenced by this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_count: Option<usize>,
    /// Format 2 only: total plaintext size of blobs referenced by this snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_bytes: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BlobHeader {
    format: u32,
    blob_id: String,
    size_bytes: u64,
    nonce_prefix: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub format: u32,
    pub blob_mode: String,
    pub blobs: Vec<ManifestBlob>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestBlob {
    pub rel: String,
    pub sha256: String,
    pub blob_id: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub create_time: String,
    pub homestead: Option<String>,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RepoBackupInfo {
    pub create_time: String,
    pub homestead: Option<String>,
    pub format: u32,
    pub blob_mode: String,
    /// Number of media/file blobs referenced by this snapshot.
    pub files: usize,
    /// Total plaintext bytes covered by this snapshot (DB + referenced blobs).
    pub bytes: u64,
    /// On-disk byte size of the snapshot `.hsbackup` file itself.
    pub snapshot_bytes: u64,
    /// Number of newly encrypted blobs written to `blobs/` during this run.
    pub new_blobs: usize,
    /// Number of unchanged blobs reused without re-encrypting or rewriting.
    pub reused_blobs: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GcReport {
    pub removed_blobs: usize,
    pub freed_bytes: u64,
    pub live_blobs: usize,
    pub aborted: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RepoStats {
    pub blob_count: usize,
    pub blob_bytes: u64,
    pub snapshot_count: usize,
    pub snapshot_bytes: u64,
}

fn safe_rel_path(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('/')
        && name
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).map_err(io)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex(&hasher.finalize()))
}

/// If `rel` matches `<2-hex>/<64-hex>` (the content-addressed layout used by
/// `Store::put_blob`), returns the SHA-256 hex without reading the file;
/// otherwise hashes the file on disk.
fn infer_or_hash_blob_sha256(rel: &str, path: &Path) -> Result<String> {
    if let Some((prefix, hash)) = rel.split_once('/') {
        if prefix.len() == 2
            && !hash.contains('/')
            && is_valid_hex64(hash)
            && hash.starts_with(prefix)
        {
            return Ok(hash.to_string());
        }
    }
    sha256_file(path)
}

fn write_encrypted_blob(
    src_path: &Path,
    dest_path: &Path,
    data_key: &[u8; 32],
    blob_id: &str,
    expected_sha256: &str,
) -> Result<u64> {
    let size_bytes = std::fs::metadata(src_path).map_err(io)?.len();
    let parent = dest_path.parent().expect("repo blob subdir");
    std::fs::create_dir_all(parent).map_err(io)?;
    let tmp = parent.join(format!(".{blob_id}.{}.partial", crate::ids::random(6)));

    let res = (|| -> Result<u64> {
        let mut prefix = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut prefix);
        let header = BlobHeader {
            format: 2,
            blob_id: blob_id.to_string(),
            size_bytes,
            nonce_prefix: b64().encode(prefix),
        };
        let header_bytes =
            serde_json::to_vec(&header).map_err(|e| Error::Internal(e.to_string()))?;

        let out_file = std::fs::File::create(&tmp).map_err(io)?;
        let mut out = std::io::BufWriter::new(out_file);
        out.write_all(BLOB_MAGIC).map_err(io)?;
        out.write_all(&(header_bytes.len() as u32).to_be_bytes())
            .map_err(io)?;
        out.write_all(&header_bytes).map_err(io)?;

        let mut sealer = Sealer {
            out: &mut out,
            cipher: XChaCha20Poly1305::new(&(*data_key).into()),
            prefix,
            aad: header_bytes,
            counter: 0,
            buf: Vec::with_capacity(CHUNK),
        };

        let mut f = std::fs::File::open(src_path).map_err(io)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut left = size_bytes;
        while left > 0 {
            let n = f.read(&mut buf).map_err(io)?;
            if n == 0 {
                return Err(Error::Internal(format!(
                    "{} changed while backing up",
                    src_path.display()
                )));
            }
            let n = n.min(left as usize);
            hasher.update(&buf[..n]);
            sealer.write(&buf[..n])?;
            left -= n as u64;
        }
        let actual_sha = hex(&hasher.finalize());
        if actual_sha != expected_sha256 {
            return Err(Error::Internal(format!(
                "blob {} failed integrity check while backing up",
                src_path.display()
            )));
        }
        sealer.finish()?;
        let inner = out
            .into_inner()
            .map_err(|e| Error::Internal(format!("flush backup blob: {e}")))?;
        inner.sync_all().map_err(io)?;
        Ok(size_bytes)
    })();

    match res {
        Ok(n) => {
            if let Err(e) = std::fs::rename(&tmp, dest_path) {
                let _ = std::fs::remove_file(&tmp);
                if !dest_path.is_file() {
                    return Err(io(e));
                }
            }
            Ok(n)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn read_blob_header_raw(input: &mut impl Read) -> Result<(BlobHeader, Vec<u8>)> {
    let mut magic = [0u8; 6];
    input.read_exact(&mut magic).map_err(io)?;
    if magic != BLOB_MAGIC {
        return Err(Error::invalid("backup blob file is damaged"));
    }
    let mut len = [0u8; 4];
    input.read_exact(&mut len).map_err(io)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_HEADER {
        return Err(Error::invalid("backup blob header is damaged"));
    }
    let mut bytes = vec![0u8; len];
    input.read_exact(&mut bytes).map_err(io)?;
    let header: BlobHeader = serde_json::from_slice(&bytes)
        .map_err(|_| Error::invalid("backup blob header is damaged"))?;
    Ok((header, bytes))
}

fn open_encrypted_blob<'a, R: Read>(
    input: &'a mut R,
    data_key: &[u8; 32],
    expected_blob_id: &str,
    expected_size: u64,
) -> Result<(BlobHeader, Opener<'a, R>)> {
    let (header, aad) = read_blob_header_raw(input)?;
    if header.format != 2 {
        return Err(Error::invalid(
            "this backup blob is from a newer Homestead; update first",
        ));
    }
    if header.blob_id != expected_blob_id || header.size_bytes != expected_size {
        return Err(Error::invalid(
            "backup blob identity or size does not match snapshot manifest",
        ));
    }
    let prefix: [u8; 16] = b64()
        .decode(&header.nonce_prefix)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::invalid("backup blob header is damaged"))?;
    let opener = Opener {
        input,
        cipher: XChaCha20Poly1305::new(&(*data_key).into()),
        prefix,
        aad,
        counter: 0,
        buf: Vec::new(),
        at: 0,
        done: false,
    };
    Ok((header, opener))
}

/// Streams a single encrypted `.hsblob` through AEAD decryption and SHA-256
/// verification, optionally writing the plaintext into `sink`.
fn decrypt_and_verify_blob(
    blob_path: &Path,
    data_key: &[u8; 32],
    entry: &ManifestBlob,
    mut sink: Option<&mut dyn Write>,
) -> Result<u64> {
    let f = std::fs::File::open(blob_path).map_err(|_| {
        Error::invalid(format!(
            "backup is missing blob {} ({})",
            entry.rel, entry.blob_id
        ))
    })?;
    let mut reader = std::io::BufReader::new(f);
    let (_bh, mut opener) =
        open_encrypted_blob(&mut reader, data_key, &entry.blob_id, entry.size_bytes)?;
    let mut hasher = Sha256::new();
    let mut left = entry.size_bytes;
    while left > 0 {
        let n = left.min(64 * 1024) as usize;
        let chunk = opener.take(n)?;
        hasher.update(&chunk);
        if let Some(ref mut w) = sink {
            w.write_all(&chunk).map_err(io)?;
        }
        left -= n as u64;
    }
    if !opener.at_end()? {
        return Err(Error::invalid("backup blob has trailing data"));
    }
    let actual_sha = hex(&hasher.finalize());
    if actual_sha != entry.sha256 {
        return Err(Error::invalid(format!(
            "backup blob {} failed checksum verification",
            entry.rel
        )));
    }
    Ok(entry.size_bytes)
}

impl Store {
    /// The default folder for backups, beside the database: `<db>.backups`.
    pub fn default_backup_dir(&self) -> PathBuf {
        let mut s = self.blob_dir.as_os_str().to_owned();
        let text = s.to_string_lossy().into_owned();
        if let Some(base) = text.strip_suffix(".files") {
            s = format!("{base}.backups").into();
        } else {
            s.push(".backups");
        }
        s.into()
    }

    pub fn has_recovery_key(&self) -> Result<bool> {
        Ok(self.setting("recovery_hash")?.is_some())
    }

    /// Makes a new recovery key and returns it, the only time it's shown.
    /// Backups made from now on open with it; older ones need the old key.
    pub fn create_recovery_key(&self) -> Result<String> {
        let key = new_recovery_key();
        let data_key = self.data_key()?;
        let salt = SaltString::generate(&mut rand::thread_rng());
        let hash = argon()
            .hash_password(normalize(&key).as_bytes(), &salt)
            .map_err(crypto)?
            .to_string();
        self.put_setting("recovery_hash", &hash)?;
        self.put_setting("backup_key_wrapped", &wrap(&data_key, &key)?)?;
        Ok(key)
    }

    pub fn check_recovery_key(&self, key: &str) -> Result<bool> {
        let Some(hash) = self.setting("recovery_hash")? else {
            return Ok(false);
        };
        let parsed = PasswordHash::new(&hash).map_err(crypto)?;
        Ok(argon()
            .verify_password(normalize(key).as_bytes(), &parsed)
            .is_ok())
    }

    fn data_key(&self) -> Result<[u8; 32]> {
        if let Some(k) = self.setting("backup_key")? {
            return b64()
                .decode(k)
                .ok()
                .and_then(|b| b.try_into().ok())
                .ok_or_else(|| Error::Internal("the backup key is damaged".into()));
        }
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        self.put_setting("backup_key", &b64().encode(key))?;
        Ok(key)
    }

    fn snapshot_db_to_temp(&self) -> Result<PathBuf> {
        if self.db.is_remote() {
            return Err(Error::FailedPrecondition(
                "local SQLite snapshot backup is only supported for local SQLite databases; use your remote database provider's native backups".into(),
            ));
        }
        let snapshot =
            std::env::temp_dir().join(format!("homestead-snapshot-{}.db", crate::ids::random(12)));
        self.conn()
            .execute("VACUUM INTO ?1", [snapshot.to_string_lossy()])?;
        if let Ok(snap_db) = crate::db::SqliteBackend::open(&snapshot) {
            let snap_conn = crate::db::DbConn::from_backend(std::sync::Arc::new(snap_db));
            let _ = crate::ai::scrub_legacy_steward_key_conn(&snap_conn);
        }
        Ok(snapshot)
    }

    /// Writes a portable Format-1 encrypted backup of everything: the database
    /// and every file in one stream. Needs a recovery key.
    pub fn write_backup(&self, out: &mut impl Write) -> Result<BackupInfo> {
        let wrapped = self.setting("backup_key_wrapped")?.ok_or_else(|| {
            Error::FailedPrecondition("make a recovery key first; it's what opens backups".into())
        })?;
        let data_key = self.data_key()?;
        let snapshot = self.snapshot_db_to_temp()?;
        let result = (|| {
            let mut prefix = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut prefix);
            let header = Header {
                format: 1,
                create_time: timefmt::now(),
                homestead: self.setting("homestead_name")?,
                wrapped_key: wrapped,
                nonce_prefix: b64().encode(prefix),
                blob_mode: None,
                blob_count: None,
                blob_bytes: None,
            };
            let header_bytes =
                serde_json::to_vec(&header).map_err(|e| Error::Internal(e.to_string()))?;
            out.write_all(MAGIC).map_err(io)?;
            out.write_all(&(header_bytes.len() as u32).to_be_bytes())
                .map_err(io)?;
            out.write_all(&header_bytes).map_err(io)?;
            let mut w = Sealer {
                out,
                cipher: XChaCha20Poly1305::new(&data_key.into()),
                prefix,
                aad: header_bytes,
                counter: 0,
                buf: Vec::with_capacity(CHUNK),
            };
            let mut files = 0;
            let mut bytes = 0u64;
            bytes += entry(&mut w, "homestead.db", &snapshot)?;
            if self.is_local_blob_backend() {
                for (rel, path) in walk(&self.blob_dir)? {
                    bytes += entry(&mut w, &format!("files/{rel}"), &path)?;
                    files += 1;
                }
            } else {
                for (sha256, _size_bytes, _ct) in self.distinct_blob_objects()? {
                    let rel = format!("{}/{sha256}", &sha256[..2]);
                    let staged = self.stage_blob_to_temp(&sha256)?;
                    let added = entry(&mut w, &format!("files/{rel}"), &staged);
                    let _ = std::fs::remove_file(&staged);
                    bytes += added?;
                    files += 1;
                }
            }
            w.write(&[0])?;
            w.finish()?;
            Ok(BackupInfo {
                create_time: header.create_time,
                homestead: header.homestead,
                files,
                bytes,
            })
        })();
        let _ = std::fs::remove_file(&snapshot);
        result
    }

    /// Writes a Format-2 deduplicated (or DB-only) encrypted snapshot into
    /// `backup_dir/<snapshot_name>`. Unchanged blobs are reused without
    /// re-encrypting or rewriting.
    pub fn write_repo_backup(
        &self,
        backup_dir: &Path,
        snapshot_name: &str,
        mode: BackupBlobMode,
    ) -> Result<RepoBackupInfo> {
        let wrapped = self.setting("backup_key_wrapped")?.ok_or_else(|| {
            Error::FailedPrecondition("make a recovery key first; it's what opens backups".into())
        })?;
        let data_key = self.data_key()?;
        std::fs::create_dir_all(backup_dir).map_err(|e| {
            Error::FailedPrecondition(format!("can't use {}: {e}", backup_dir.display()))
        })?;

        let snapshot_db = self.snapshot_db_to_temp()?;
        let tmp_snap = backup_dir.join(format!("{snapshot_name}.partial"));
        let final_snap = backup_dir.join(snapshot_name);

        let result = (|| -> Result<RepoBackupInfo> {
            let mut manifest_blobs = Vec::new();
            let mut new_blobs = 0usize;
            let mut reused_blobs = 0usize;
            let mut blob_bytes_total = 0u64;

            if mode == BackupBlobMode::Deduplicated {
                if self.is_local_blob_backend() {
                    for (rel, path) in walk(&self.blob_dir)? {
                        let size_bytes = std::fs::metadata(&path).map_err(io)?.len();
                        let sha256 = infer_or_hash_blob_sha256(&rel, &path)?;
                        let blob_id = backup_blob_id(&data_key, &rel, &sha256);
                        let dest = repo_blob_path(backup_dir, &blob_id);
                        let already_present = std::fs::metadata(&dest)
                            .is_ok_and(|m| m.is_file() && m.len() > 0);
                        if already_present {
                            reused_blobs += 1;
                        } else {
                            write_encrypted_blob(&path, &dest, &data_key, &blob_id, &sha256)?;
                            new_blobs += 1;
                        }
                        blob_bytes_total = blob_bytes_total.saturating_add(size_bytes);
                        manifest_blobs.push(ManifestBlob {
                            rel,
                            sha256,
                            blob_id,
                            size_bytes,
                        });
                    }
                } else {
                    for (sha256, db_size, _ct) in self.distinct_blob_objects()? {
                        let rel = format!("{}/{sha256}", &sha256[..2]);
                        let blob_id = backup_blob_id(&data_key, &rel, &sha256);
                        let dest = repo_blob_path(backup_dir, &blob_id);
                        let already_present = std::fs::metadata(&dest)
                            .is_ok_and(|m| m.is_file() && m.len() > 0);
                        let size_bytes = if already_present {
                            reused_blobs += 1;
                            db_size
                        } else {
                            let staged = self.stage_blob_to_temp(&sha256)?;
                            let sz = std::fs::metadata(&staged).map_err(io)?.len();
                            let write_res =
                                write_encrypted_blob(&staged, &dest, &data_key, &blob_id, &sha256);
                            let _ = std::fs::remove_file(&staged);
                            write_res?;
                            new_blobs += 1;
                            sz
                        };
                        blob_bytes_total = blob_bytes_total.saturating_add(size_bytes);
                        manifest_blobs.push(ManifestBlob {
                            rel,
                            sha256,
                            blob_id,
                            size_bytes,
                        });
                    }
                }
            }

            let manifest = SnapshotManifest {
                format: 2,
                blob_mode: mode.as_str().to_string(),
                blobs: manifest_blobs,
            };
            let manifest_bytes =
                serde_json::to_vec(&manifest).map_err(|e| Error::Internal(e.to_string()))?;

            let mut prefix = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut prefix);
            let header = Header {
                format: 2,
                create_time: timefmt::now(),
                homestead: self.setting("homestead_name")?,
                wrapped_key: wrapped,
                nonce_prefix: b64().encode(prefix),
                blob_mode: Some(mode.as_str().to_string()),
                blob_count: Some(manifest.blobs.len()),
                blob_bytes: Some(blob_bytes_total),
            };
            let header_bytes =
                serde_json::to_vec(&header).map_err(|e| Error::Internal(e.to_string()))?;

            let db_bytes = {
                let file = std::fs::File::create(&tmp_snap).map_err(|e| {
                    Error::FailedPrecondition(format!(
                        "can't write to {}: {e}",
                        backup_dir.display()
                    ))
                })?;
                let mut out = std::io::BufWriter::new(file);
                out.write_all(MAGIC).map_err(io)?;
                out.write_all(&(header_bytes.len() as u32).to_be_bytes())
                    .map_err(io)?;
                out.write_all(&header_bytes).map_err(io)?;
                let mut w = Sealer {
                    out: &mut out,
                    cipher: XChaCha20Poly1305::new(&data_key.into()),
                    prefix,
                    aad: header_bytes,
                    counter: 0,
                    buf: Vec::with_capacity(CHUNK),
                };
                // Place manifest.json first so GC can read referenced blobs from the
                // very first chunk without decrypting the full SQLite database.
                entry_bytes(&mut w, "manifest.json", &manifest_bytes)?;
                let snap_payload_bytes = entry(&mut w, "homestead.db", &snapshot_db)?;
                w.write(&[0])?;
                w.finish()?;
                let inner = out
                    .into_inner()
                    .map_err(|e| Error::Internal(format!("flush snapshot: {e}")))?;
                inner.sync_all().map_err(io)?;
                snap_payload_bytes
            };

            std::fs::rename(&tmp_snap, &final_snap).map_err(io)?;
            let snapshot_bytes = std::fs::metadata(&final_snap).map_err(io)?.len();

            Ok(RepoBackupInfo {
                create_time: header.create_time,
                homestead: header.homestead,
                format: 2,
                blob_mode: mode.as_str().to_string(),
                files: manifest.blobs.len(),
                bytes: db_bytes.saturating_add(blob_bytes_total),
                snapshot_bytes,
                new_blobs,
                reused_blobs,
            })
        })();

        let _ = std::fs::remove_file(&snapshot_db);
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp_snap);
        }
        result
    }

    /// Garbage-collects unreferenced `.hsblob` files in `<backup_dir>/blobs/`
    /// after old snapshots have been pruned.
    ///
    /// Conservative safety rule: if ANY retained Format-2 snapshot cannot be
    /// opened or decrypted with this Homestead's `data_key`, GC aborts without
    /// deleting a single blob. Blobs younger than `min_age` are also spared.
    pub fn gc_backup_repo(
        &self,
        backup_dir: &Path,
        retained_snapshots: &[String],
        min_age: Duration,
    ) -> Result<GcReport> {
        let blobs_root = backup_dir.join("blobs");
        if !blobs_root.is_dir() {
            return Ok(GcReport::default());
        }
        let data_key = self.data_key()?;
        let mut live_ids: HashSet<String> = HashSet::new();

        for name in retained_snapshots {
            let path = backup_dir.join(name);
            let Ok(mut f) = std::fs::File::open(&path) else {
                return Ok(GcReport {
                    aborted: true,
                    ..Default::default()
                });
            };
            let mut reader = std::io::BufReader::new(&mut f);
            let Ok((header, aad)) = read_header_raw(&mut reader) else {
                return Ok(GcReport {
                    aborted: true,
                    ..Default::default()
                });
            };
            if header.format == 1 {
                continue;
            }
            if header.format != 2 {
                return Ok(GcReport {
                    aborted: true,
                    ..Default::default()
                });
            }
            match read_v2_manifest_with_key(&mut reader, &header, aad, &data_key) {
                Ok(manifest) => {
                    for b in manifest.blobs {
                        live_ids.insert(b.blob_id);
                    }
                }
                Err(_) => {
                    return Ok(GcReport {
                        aborted: true,
                        ..Default::default()
                    });
                }
            }
        }

        let now = SystemTime::now();
        let mut removed_blobs = 0usize;
        let mut freed_bytes = 0u64;
        let Ok(shards) = std::fs::read_dir(&blobs_root) else {
            return Ok(GcReport {
                live_blobs: live_ids.len(),
                ..Default::default()
            });
        };
        for shard in shards.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&shard_path) else {
                continue;
            };
            let mut remaining_in_shard = 0usize;
            for entry in entries.flatten() {
                let p = entry.path();
                let fname = entry.file_name();
                let fname_s = fname.to_string_lossy();
                let Some(blob_id) = fname_s.strip_suffix(".hsblob") else {
                    remaining_in_shard += 1;
                    continue;
                };
                if live_ids.contains(blob_id) {
                    remaining_in_shard += 1;
                    continue;
                }
                if min_age > Duration::ZERO {
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(mtime) = meta.modified() {
                            if now.duration_since(mtime).unwrap_or(Duration::ZERO) < min_age {
                                remaining_in_shard += 1;
                                continue;
                            }
                        }
                    }
                }
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if std::fs::remove_file(&p).is_ok() {
                    removed_blobs += 1;
                    freed_bytes = freed_bytes.saturating_add(size);
                } else {
                    remaining_in_shard += 1;
                }
            }
            if remaining_in_shard == 0 {
                let _ = std::fs::remove_dir(&shard_path);
            }
        }

        Ok(GcReport {
            removed_blobs,
            freed_bytes,
            live_blobs: live_ids.len(),
            aborted: false,
        })
    }

    /// Exports any backup snapshot in `backup_dir` as a self-contained portable
    /// Format-1 (`HSBK1\n`) stream. For Format-2 deduplicated snapshots, blobs
    /// are decrypted and re-sealed on the fly with bounded 64 KB buffers (no
    /// recovery key needed since the hub owns `data_key`, while keeping the
    /// snapshot's original `wrapped_key`).
    pub fn export_portable_backup(
        &self,
        backup_dir: &Path,
        snapshot_name: &str,
        out: &mut impl Write,
    ) -> Result<BackupInfo> {
        let path = backup_dir.join(snapshot_name);
        let mut f = std::fs::File::open(&path).map_err(io)?;
        let header = read_header(&mut f)?;
        if header.format == 1 {
            drop(f);
            let mut f = std::fs::File::open(&path).map_err(io)?;
            let bytes = std::io::copy(&mut f, out).map_err(io)?;
            out.flush().map_err(io)?;
            return Ok(BackupInfo {
                create_time: header.create_time,
                homestead: header.homestead,
                files: 0,
                bytes,
            });
        }
        if header.format != 2 {
            return Err(Error::invalid(
                "this backup is from a newer Homestead; update first",
            ));
        }

        let data_key = self.data_key()?;
        let tmp = TempDirGuard(
            std::env::temp_dir().join(format!("homestead-export-{}", crate::ids::random(12))),
        );
        std::fs::create_dir_all(&tmp.0).map_err(io)?;

        let mut src = std::io::BufReader::new(std::fs::File::open(&path).map_err(io)?);
        let (snap_header, _files, _bytes) = unpack_with_key(&mut src, &data_key, &tmp.0)?;
        let db_path = tmp.0.join("homestead.db");
        let manifest_path = tmp.0.join("manifest.json");
        if !db_path.is_file() || !manifest_path.is_file() {
            return Err(Error::invalid("snapshot is missing database or manifest"));
        }
        let manifest: SnapshotManifest = serde_json::from_slice(
            &std::fs::read(&manifest_path).map_err(io)?,
        )
        .map_err(|_| Error::invalid("snapshot manifest is damaged"))?;

        let mut prefix = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut prefix);
        let v1_header = Header {
            format: 1,
            create_time: snap_header.create_time.clone(),
            homestead: snap_header.homestead.clone(),
            wrapped_key: snap_header.wrapped_key,
            nonce_prefix: b64().encode(prefix),
            blob_mode: None,
            blob_count: None,
            blob_bytes: None,
        };
        let header_bytes =
            serde_json::to_vec(&v1_header).map_err(|e| Error::Internal(e.to_string()))?;
        out.write_all(MAGIC).map_err(io)?;
        out.write_all(&(header_bytes.len() as u32).to_be_bytes())
            .map_err(io)?;
        out.write_all(&header_bytes).map_err(io)?;

        let mut sealer = Sealer {
            out,
            cipher: XChaCha20Poly1305::new(&data_key.into()),
            prefix,
            aad: header_bytes,
            counter: 0,
            buf: Vec::with_capacity(CHUNK),
        };

        let mut total_bytes = entry(&mut sealer, "homestead.db", &db_path)?;
        let mut files = 0usize;

        if manifest.blob_mode == "deduplicated" {
            for b in &manifest.blobs {
                if !safe_rel_path(&b.rel) {
                    return Err(Error::invalid("snapshot manifest has an unsafe blob path"));
                }
                let entry_name = format!("files/{}", b.rel);
                sealer.write(&[1])?;
                sealer.write(&(entry_name.len() as u16).to_be_bytes())?;
                sealer.write(entry_name.as_bytes())?;
                sealer.write(&b.size_bytes.to_be_bytes())?;

                let blob_path = repo_blob_path(backup_dir, &b.blob_id);
                let f = std::fs::File::open(&blob_path).map_err(|_| {
                    Error::invalid(format!(
                        "backup is missing blob {} ({})",
                        b.rel, b.blob_id
                    ))
                })?;
                let mut reader = std::io::BufReader::new(f);
                let (_bh, mut opener) =
                    open_encrypted_blob(&mut reader, &data_key, &b.blob_id, b.size_bytes)?;
                let mut hasher = Sha256::new();
                let mut left = b.size_bytes;
                while left > 0 {
                    let n = left.min(64 * 1024) as usize;
                    let chunk = opener.take(n)?;
                    hasher.update(&chunk);
                    sealer.write(&chunk)?;
                    left -= n as u64;
                }
                if !opener.at_end()? {
                    return Err(Error::invalid("backup blob has trailing data"));
                }
                if hex(&hasher.finalize()) != b.sha256 {
                    return Err(Error::invalid(format!(
                        "backup blob {} failed checksum verification",
                        b.rel
                    )));
                }
                total_bytes = total_bytes.saturating_add(b.size_bytes);
                files += 1;
            }
        }
        let unpacked_apps = tmp.0.join("apps");
        if unpacked_apps.is_dir() {
            for (rel, path) in walk(&unpacked_apps)? {
                total_bytes =
                    total_bytes.saturating_add(entry(&mut sealer, &format!("apps/{rel}"), &path)?);
                files += 1;
            }
        }

        sealer.write(&[0])?;
        sealer.finish()?;

        Ok(BackupInfo {
            create_time: v1_header.create_time,
            homestead: v1_header.homestead,
            files,
            bytes: total_bytes,
        })
    }

    /// Replaces this store's contents with a single-stream backup (Format 1, or
    /// Format 2 `db_only`). Used on a new computer, before setup.
    pub fn restore_backup(&self, input: &mut impl Read, recovery: &str) -> Result<BackupInfo> {
        let tmp = TempDirGuard(
            std::env::temp_dir().join(format!("homestead-restore-{}", crate::ids::random(12))),
        );
        std::fs::create_dir_all(&tmp.0).map_err(io)?;
        let (header, _data_key, files, bytes) = unpack_any(input, recovery, &tmp.0)?;
        if header.format == 2 && header.blob_mode.as_deref() != Some("db_only") {
            // Check manifest to be certain
            let manifest_path = tmp.0.join("manifest.json");
            let is_db_only = manifest_path.is_file()
                && serde_json::from_slice::<SnapshotManifest>(
                    &std::fs::read(&manifest_path).map_err(io)?,
                )
                .is_ok_and(|m| m.blob_mode == "db_only" || m.blobs.is_empty());
            if !is_db_only {
                return Err(Error::invalid(
                    "this snapshot uses a deduplicated backup folder; restore from the backup folder or download a portable backup file",
                ));
            }
        }
        let db = tmp.0.join("homestead.db");
        if !db.exists() {
            return Err(Error::invalid("this backup has no database"));
        }
        self.apply_restored_dir(&db, &tmp.0.join("files"))?;
        let restored_files = if header.format == 2 { 0 } else { files };
        Ok(BackupInfo {
            create_time: header.create_time,
            homestead: header.homestead,
            files: restored_files,
            bytes,
        })
    }

    /// Restores from either a backup **folder** (picking `snapshot_name` or the
    /// latest `.hsbackup` inside it) or a direct `.hsbackup` file path,
    /// supporting both Format 1 archives and Format 2 deduplicated repositories.
    pub fn restore_backup_from_path(
        &self,
        source: &Path,
        snapshot_name: Option<&str>,
        recovery: &str,
    ) -> Result<BackupInfo> {
        let (backup_dir, snapshot_path) = resolve_snapshot_source(source, snapshot_name)?;
        let mut probe = std::io::BufReader::new(std::fs::File::open(&snapshot_path).map_err(io)?);
        let header = read_header(&mut probe)?;
        drop(probe);

        if header.format == 1 {
            let mut f = std::io::BufReader::new(std::fs::File::open(&snapshot_path).map_err(io)?);
            return self.restore_backup(&mut f, recovery);
        }
        if header.format != 2 {
            return Err(Error::invalid(
                "this backup is from a newer Homestead; update first",
            ));
        }

        let tmp = TempDirGuard(
            std::env::temp_dir().join(format!("homestead-restore-{}", crate::ids::random(12))),
        );
        std::fs::create_dir_all(&tmp.0).map_err(io)?;

        let mut f = std::io::BufReader::new(std::fs::File::open(&snapshot_path).map_err(io)?);
        let (snap_header, data_key, _entries, db_bytes) = unpack_any(&mut f, recovery, &tmp.0)?;
        let db = tmp.0.join("homestead.db");
        let manifest_path = tmp.0.join("manifest.json");
        if !db.is_file() || !manifest_path.is_file() {
            return Err(Error::invalid("this backup is missing its database or manifest"));
        }
        let manifest: SnapshotManifest = serde_json::from_slice(
            &std::fs::read(&manifest_path).map_err(io)?,
        )
        .map_err(|_| Error::invalid("this backup's manifest is damaged"))?;

        let files_stage = tmp.0.join("files");
        let mut total_bytes = db_bytes;
        let mut files = 0usize;

        // Decrypt and verify EVERY referenced blob into the temp staging folder
        // BEFORE touching the live database or blob directory (all-or-nothing).
        if manifest.blob_mode == "deduplicated" {
            for b in &manifest.blobs {
                if !safe_rel_path(&b.rel) {
                    return Err(Error::invalid("this backup has an unsafe file name"));
                }
                let dest = files_stage.join(&b.rel);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(io)?;
                }
                let mut out = std::io::BufWriter::new(std::fs::File::create(&dest).map_err(io)?);
                let src_blob = repo_blob_path(&backup_dir, &b.blob_id);
                let n = decrypt_and_verify_blob(&src_blob, &data_key, b, Some(&mut out))?;
                out.flush().map_err(io)?;
                total_bytes = total_bytes.saturating_add(n);
                files += 1;
            }
        }

        self.apply_restored_dir(&db, &files_stage)?;
        Ok(BackupInfo {
            create_time: snap_header.create_time,
            homestead: snap_header.homestead,
            files,
            bytes: total_bytes,
        })
    }

    fn apply_restored_dir(&self, db: &Path, files_dir: &Path) -> Result<()> {
        if self.db.is_remote() {
            return Err(Error::FailedPrecondition(
                "local SQLite backup restore is only supported for local SQLite databases".into(),
            ));
        }
        {
            let sqlite = self
                .db
                .as_any()
                .downcast_ref::<crate::db::SqliteBackend>()
                .ok_or_else(|| {
                    Error::FailedPrecondition(
                        "backup restore requires a local SqliteBackend".into(),
                    )
                })?;
            let db_path = db.to_path_buf();
            sqlite.with_raw_connection(move |conn| {
                conn.restore(
                    rusqlite::DatabaseName::Main,
                    &db_path,
                    None::<fn(rusqlite::backup::Progress)>,
                )?;
                Ok(())
            })?;
            let conn = self.conn();
            crate::store::ensure_schema(&conn)?;
        }
        self.clear_ai_secret_after_restore();
        if files_dir.is_dir() {
            if self.is_local_blob_backend() {
                for (rel, path) in walk(files_dir)? {
                    let dest = self.blob_dir.join(&rel);
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent).map_err(io)?;
                    }
                    std::fs::copy(&path, &dest).map_err(io)?;
                }
            } else {
                for (rel, path) in walk(files_dir)? {
                    let sha256 = infer_or_hash_blob_sha256(&rel, &path)?;
                    let size_bytes = std::fs::metadata(&path).map_err(io)?.len();
                    let tmp = self.blob_temp_path()?;
                    std::fs::copy(&path, &tmp).map_err(io)?;
                    let ct = self
                        .conn()
                        .query_row(
                            "SELECT content_type FROM blobs WHERE sha256 = ?1 LIMIT 1",
                            crate::db::params![sha256],
                            |r| r.get::<String>(0),
                        )
                        .unwrap_or_else(|_| "application/octet-stream".to_string());
                    self.blob_backend
                        .put_from_temp_file(&sha256, &tmp, size_bytes, &ct)?;
                }
            }
        }
        Ok(())
    }

    fn distinct_blob_objects(&self) -> Result<Vec<(String, u64, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT sha256, MAX(size_bytes), MIN(content_type)
             FROM blobs
             GROUP BY sha256
             ORDER BY sha256 ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let sz: i64 = r.get(1)?;
            Ok((r.get::<String>(0)?, sz.max(0) as u64, r.get::<String>(2)?))
        })?;
        rows.collect::<std::result::Result<_, _>>()
    }

    fn stage_blob_to_temp(&self, sha256: &str) -> Result<PathBuf> {
        let tmp = self.blob_temp_path()?;
        let res = (|| -> Result<()> {
            let mut out = std::fs::File::create(&tmp).map_err(io)?;
            match self.blob_backend.open_stream(sha256, None)? {
                crate::blob_store::BlobReadStream::LocalFile(p) => {
                    let mut src = std::fs::File::open(p).map_err(io)?;
                    std::io::copy(&mut src, &mut out).map_err(io)?;
                }
                crate::blob_store::BlobReadStream::Reader(mut r) => {
                    std::io::copy(&mut r, &mut out).map_err(io)?;
                }
            }
            out.sync_all().map_err(io)?;
            Ok(())
        })();
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(tmp)
    }
}

fn resolve_snapshot_source(source: &Path, snapshot_name: Option<&str>) -> Result<(PathBuf, PathBuf)> {
    if source.is_file() {
        let parent = source
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        return Ok((parent, source.to_path_buf()));
    }
    if !source.is_dir() {
        return Err(Error::NotFound(format!(
            "backup path not found: {}",
            source.display()
        )));
    }
    if let Some(name) = snapshot_name.map(str::trim).filter(|s| !s.is_empty()) {
        if name.contains(['/', '\\']) || name.contains("..") || !name.ends_with(".hsbackup") {
            return Err(Error::invalid("invalid snapshot name"));
        }
        let p = source.join(name);
        if !p.is_file() {
            return Err(Error::NotFound(format!("snapshot {name} not found")));
        }
        return Ok((source.to_path_buf(), p));
    }
    let mut names: Vec<String> = std::fs::read_dir(source)
        .map_err(io)?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".hsbackup"))
        .collect();
    names.sort();
    let latest = names.pop().ok_or_else(|| {
        Error::NotFound(format!("no .hsbackup files found in {}", source.display()))
    })?;
    Ok((source.to_path_buf(), source.join(latest)))
}

fn read_header_raw(input: &mut impl Read) -> Result<(Header, Vec<u8>)> {
    let mut magic = [0u8; 6];
    input.read_exact(&mut magic).map_err(io)?;
    if magic != MAGIC {
        return Err(Error::invalid("that isn't a Homestead backup"));
    }
    let mut len = [0u8; 4];
    input.read_exact(&mut len).map_err(io)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_HEADER {
        return Err(Error::invalid("that isn't a Homestead backup"));
    }
    let mut bytes = vec![0u8; len];
    input.read_exact(&mut bytes).map_err(io)?;
    let header = serde_json::from_slice(&bytes)
        .map_err(|_| Error::invalid("this backup's header is damaged"))?;
    Ok((header, bytes))
}

/// Reads a backup's header without opening it.
pub fn read_header(input: &mut impl Read) -> Result<Header> {
    Ok(read_header_raw(input)?.0)
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn check_sqlite_integrity(db: &Path) -> Result<()> {
    let conn = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| Error::invalid(format!("database could not be opened: {e}")))?;
    let mut stmt = conn
        .prepare("PRAGMA integrity_check")
        .map_err(|e| Error::invalid(format!("database integrity check failed: {e}")))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| Error::invalid(format!("database integrity check failed: {e}")))?;
    let mut problems = Vec::new();
    let mut saw_row = false;
    for row in rows {
        saw_row = true;
        let val =
            row.map_err(|e| Error::invalid(format!("database integrity check failed: {e}")))?;
        if val != "ok" {
            problems.push(val);
        }
    }
    if !saw_row || !problems.is_empty() {
        let msg = if problems.is_empty() {
            "database integrity check returned no result".to_string()
        } else {
            format!("database integrity check failed: {}", problems.join("; "))
        };
        return Err(Error::invalid(msg));
    }
    Ok(())
}

/// Decrypts a single-file backup into an isolated temporary directory and runs
/// SQLite's `PRAGMA integrity_check` without touching any live store.
pub fn verify_backup(input: &mut impl Read, recovery: &str) -> Result<BackupInfo> {
    let tmp = TempDirGuard(
        std::env::temp_dir().join(format!("homestead-verify-{}", crate::ids::random(12))),
    );
    std::fs::create_dir_all(&tmp.0).map_err(io)?;
    let (header, _key, files, bytes) = unpack_any(input, recovery, &tmp.0)?;
    let db = tmp.0.join("homestead.db");
    if !db.exists() {
        return Err(Error::invalid("this backup has no database"));
    }
    check_sqlite_integrity(&db)?;
    Ok(BackupInfo {
        create_time: header.create_time,
        homestead: header.homestead,
        files: if header.format == 2 { 0 } else { files },
        bytes,
    })
}

/// Verifies a backup snapshot on disk (Format 1 or Format 2). For Format 2
/// deduplicated snapshots, verifies SQLite integrity AND streams decryption +
/// SHA-256 verification of every referenced `.hsblob` in `<dir>/blobs/`
/// without writing blobs to temporary disk space.
pub fn verify_backup_path(snapshot_path: &Path, recovery: &str) -> Result<BackupInfo> {
    let mut probe = std::io::BufReader::new(std::fs::File::open(snapshot_path).map_err(io)?);
    let header = read_header(&mut probe)?;
    drop(probe);

    if header.format == 1 {
        let mut f = std::io::BufReader::new(std::fs::File::open(snapshot_path).map_err(io)?);
        return verify_backup(&mut f, recovery);
    }
    if header.format != 2 {
        return Err(Error::invalid(
            "this backup is from a newer Homestead; update first",
        ));
    }

    let tmp = TempDirGuard(
        std::env::temp_dir().join(format!("homestead-verify-{}", crate::ids::random(12))),
    );
    std::fs::create_dir_all(&tmp.0).map_err(io)?;
    let mut f = std::io::BufReader::new(std::fs::File::open(snapshot_path).map_err(io)?);
    let (snap_header, data_key, _entries, db_bytes) = unpack_any(&mut f, recovery, &tmp.0)?;
    let db = tmp.0.join("homestead.db");
    let manifest_path = tmp.0.join("manifest.json");
    if !db.is_file() || !manifest_path.is_file() {
        return Err(Error::invalid("this backup is missing its database or manifest"));
    }
    check_sqlite_integrity(&db)?;

    let manifest: SnapshotManifest = serde_json::from_slice(
        &std::fs::read(&manifest_path).map_err(io)?,
    )
    .map_err(|_| Error::invalid("this backup's manifest is damaged"))?;

    let backup_dir = snapshot_path.parent().unwrap_or_else(|| Path::new("."));
    let mut total_bytes = db_bytes;
    let mut files = 0usize;
    if manifest.blob_mode == "deduplicated" {
        for b in &manifest.blobs {
            let blob_path = repo_blob_path(backup_dir, &b.blob_id);
            let n = decrypt_and_verify_blob(&blob_path, &data_key, b, None)?;
            total_bytes = total_bytes.saturating_add(n);
            files += 1;
        }
    }

    Ok(BackupInfo {
        create_time: snap_header.create_time,
        homestead: snap_header.homestead,
        files,
        bytes: total_bytes,
    })
}

fn read_v2_manifest_with_key<R: Read>(
    input: &mut R,
    header: &Header,
    aad: Vec<u8>,
    data_key: &[u8; 32],
) -> Result<SnapshotManifest> {
    let prefix: [u8; 16] = b64()
        .decode(&header.nonce_prefix)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::invalid("this backup's header is damaged"))?;
    let mut r = Opener {
        input,
        cipher: XChaCha20Poly1305::new(&(*data_key).into()),
        prefix,
        aad,
        counter: 0,
        buf: Vec::new(),
        at: 0,
        done: false,
    };
    loop {
        let kind = r.byte()?;
        if kind == 0 {
            return Err(Error::invalid("snapshot has no manifest"));
        }
        let name_len = u16::from_be_bytes(r.exact::<2>()?) as usize;
        let name =
            String::from_utf8(r.take(name_len)?).map_err(|_| Error::invalid("damaged backup"))?;
        let size = u64::from_be_bytes(r.exact::<8>()?);
        if name == "manifest.json" {
            if size as usize > MAX_MANIFEST_BYTES {
                return Err(Error::invalid("snapshot manifest is too large"));
            }
            let bytes = r.take(size as usize)?;
            let manifest: SnapshotManifest = serde_json::from_slice(&bytes)
                .map_err(|_| Error::invalid("snapshot manifest is damaged"))?;
            return Ok(manifest);
        }
        // Skip unexpected earlier entry
        let mut left = size;
        while left > 0 {
            let n = left.min(CHUNK as u64) as usize;
            let _ = r.take(n)?;
            left -= n as u64;
        }
    }
}

fn unpack_any(
    input: &mut impl Read,
    recovery: &str,
    dir: &Path,
) -> Result<(Header, [u8; 32], usize, u64)> {
    let (header, aad) = read_header_raw(input)?;
    if header.format != 1 && header.format != 2 {
        return Err(Error::invalid(
            "this backup is from a newer Homestead; update first",
        ));
    }
    let data_key = unwrap(&header.wrapped_key, recovery)?;
    let (files, bytes) = unpack_stream(input, &header, aad, &data_key, dir)?;
    Ok((header, data_key, files, bytes))
}

fn unpack_with_key(
    input: &mut impl Read,
    data_key: &[u8; 32],
    dir: &Path,
) -> Result<(Header, usize, u64)> {
    let (header, aad) = read_header_raw(input)?;
    if header.format != 1 && header.format != 2 {
        return Err(Error::invalid(
            "this backup is from a newer Homestead; update first",
        ));
    }
    let (files, bytes) = unpack_stream(input, &header, aad, data_key, dir)?;
    Ok((header, files, bytes))
}

fn unpack_stream(
    input: &mut impl Read,
    header: &Header,
    aad: Vec<u8>,
    data_key: &[u8; 32],
    dir: &Path,
) -> Result<(usize, u64)> {
    let prefix: [u8; 16] = b64()
        .decode(&header.nonce_prefix)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::invalid("this backup's header is damaged"))?;
    let mut r = Opener {
        input,
        cipher: XChaCha20Poly1305::new(&(*data_key).into()),
        prefix,
        aad,
        counter: 0,
        buf: Vec::new(),
        at: 0,
        done: false,
    };
    let (mut files, mut bytes) = (0, 0u64);
    loop {
        let kind = r.byte()?;
        if kind == 0 {
            break;
        }
        let name_len = u16::from_be_bytes(r.exact::<2>()?) as usize;
        let name =
            String::from_utf8(r.take(name_len)?).map_err(|_| Error::invalid("damaged backup"))?;
        if !safe_rel_path(&name) {
            return Err(Error::invalid("this backup has an unsafe file name"));
        }
        let size = u64::from_be_bytes(r.exact::<8>()?);
        let path = dir.join(&name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let mut f = std::fs::File::create(&path).map_err(io)?;
        let mut left = size;
        while left > 0 {
            let n = left.min(CHUNK as u64) as usize;
            f.write_all(&r.take(n)?).map_err(io)?;
            left -= n as u64;
        }
        if name != "homestead.db" && name != "manifest.json" {
            files += 1;
        }
        bytes += size;
    }
    if !r.at_end()? {
        return Err(Error::invalid("this backup has data after its end"));
    }
    Ok((files, bytes))
}

fn nonce(prefix: &[u8; 16], counter: u64, last: bool) -> XNonce {
    let c = if last { counter | (1 << 63) } else { counter };
    let mut n = [0u8; 24];
    n[..16].copy_from_slice(prefix);
    n[16..].copy_from_slice(&c.to_be_bytes());
    n.into()
}

struct Sealer<'a, W: Write> {
    out: &'a mut W,
    cipher: XChaCha20Poly1305,
    prefix: [u8; 16],
    aad: Vec<u8>,
    counter: u64,
    buf: Vec<u8>,
}

impl<W: Write> Sealer<'_, W> {
    fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let n = (CHUNK - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..n]);
            data = &data[n..];
            if self.buf.len() == CHUNK {
                self.seal(false)?;
            }
        }
        Ok(())
    }

    fn seal(&mut self, last: bool) -> Result<()> {
        let ct = self
            .cipher
            .encrypt(
                &nonce(&self.prefix, self.counter, last),
                Payload {
                    msg: &self.buf,
                    aad: &self.aad,
                },
            )
            .map_err(crypto)?;
        self.out.write_all(&[last as u8]).map_err(io)?;
        self.out
            .write_all(&(ct.len() as u32).to_be_bytes())
            .map_err(io)?;
        self.out.write_all(&ct).map_err(io)?;
        self.counter += 1;
        self.buf.clear();
        Ok(())
    }

    fn finish(mut self) -> Result<()> {
        self.seal(true)?;
        self.out.flush().map_err(io)
    }
}

struct Opener<'a, R: Read> {
    input: &'a mut R,
    cipher: XChaCha20Poly1305,
    prefix: [u8; 16],
    aad: Vec<u8>,
    counter: u64,
    buf: Vec<u8>,
    at: usize,
    done: bool,
}

impl<R: Read> Opener<'_, R> {
    fn next_chunk(&mut self) -> Result<()> {
        if self.done {
            return Err(Error::invalid("this backup ends early"));
        }
        let mut head = [0u8; 5];
        self.input
            .read_exact(&mut head)
            .map_err(|_| Error::invalid("this backup is cut off"))?;
        let last = head[0] == 1;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        if len > CHUNK + 16 {
            return Err(Error::invalid("damaged backup"));
        }
        let mut ct = vec![0u8; len];
        self.input
            .read_exact(&mut ct)
            .map_err(|_| Error::invalid("this backup is cut off"))?;
        self.buf = self
            .cipher
            .decrypt(
                &nonce(&self.prefix, self.counter, last),
                Payload {
                    msg: &ct,
                    aad: &self.aad,
                },
            )
            .map_err(|_| Error::invalid("this backup is damaged or was changed"))?;
        self.at = 0;
        self.counter += 1;
        self.done = last;
        Ok(())
    }

    fn take(&mut self, mut n: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(n);
        while n > 0 {
            if self.at == self.buf.len() {
                self.next_chunk()?;
                continue;
            }
            let k = n.min(self.buf.len() - self.at);
            out.extend_from_slice(&self.buf[self.at..self.at + k]);
            self.at += k;
            n -= k;
        }
        Ok(out)
    }

    fn exact<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| Error::invalid("damaged backup"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.exact::<1>()?[0])
    }

    /// True when the last chunk was read to its end and nothing follows.
    /// Consumes a trailing empty `last=true` chunk when plaintext landed on an
    /// exact `CHUNK` boundary.
    fn at_end(&mut self) -> Result<bool> {
        if !self.done && self.at == self.buf.len() {
            self.next_chunk()?;
        }
        let mut extra = [0u8; 1];
        Ok(self.done && self.at == self.buf.len() && self.input.read(&mut extra).map_err(io)? == 0)
    }
}

fn entry_bytes<W: Write>(w: &mut Sealer<'_, W>, name: &str, data: &[u8]) -> Result<u64> {
    let size = data.len() as u64;
    w.write(&[1])?;
    w.write(&(name.len() as u16).to_be_bytes())?;
    w.write(name.as_bytes())?;
    w.write(&size.to_be_bytes())?;
    w.write(data)?;
    Ok(size)
}

fn entry<W: Write>(w: &mut Sealer<'_, W>, name: &str, path: &Path) -> Result<u64> {
    let mut f = std::fs::File::open(path).map_err(io)?;
    let size = f.metadata().map_err(io)?.len();
    w.write(&[1])?;
    w.write(&(name.len() as u16).to_be_bytes())?;
    w.write(name.as_bytes())?;
    w.write(&size.to_be_bytes())?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut left = size;
    while left > 0 {
        let n = f.read(&mut buf).map_err(io)?;
        if n == 0 {
            return Err(Error::Internal(format!(
                "{} changed while backing up",
                path.display()
            )));
        }
        let n = n.min(left as usize);
        w.write(&buf[..n])?;
        left -= n as u64;
    }
    Ok(size)
}

/// Non-hidden files under `dir`, with paths relative to it.
/// Skips dot-entries like `.variants` (regenerable thumbnails) and `.tmp`.
fn walk(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries {
            let e = e.map_err(io)?;
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(dir) {
                out.push((rel.to_string_lossy().replace('\\', "/"), p.clone()));
            }
        }
    }
    out.sort();
    Ok(out)
}

/// What a backup file says about itself, for listings.
pub fn describe(path: &Path) -> Result<serde_json::Value> {
    let mut f = std::fs::File::open(path).map_err(io)?;
    let header = read_header(&mut f)?;
    let size = f.metadata().map_err(io)?.len();
    let mut v = json!({
        "create_time": header.create_time,
        "homestead": header.homestead,
        "size_bytes": size,
        "format": header.format,
    });
    if let Some(mode) = header.blob_mode {
        v["blob_mode"] = mode.into();
    }
    if let Some(count) = header.blob_count {
        v["blob_count"] = count.into();
    }
    if let Some(bytes) = header.blob_bytes {
        v["blob_bytes"] = bytes.into();
    }
    Ok(v)
}

/// Summarizes on-disk usage of snapshots and the deduplicated `blobs/` pool in
/// `backup_dir`.
pub fn describe_repo(backup_dir: &Path) -> RepoStats {
    let mut stats = RepoStats::default();
    if let Ok(rd) = std::fs::read_dir(backup_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file() && e.file_name().to_string_lossy().ends_with(".hsbackup") {
                stats.snapshot_count += 1;
                stats.snapshot_bytes = stats
                    .snapshot_bytes
                    .saturating_add(e.metadata().map(|m| m.len()).unwrap_or(0));
            }
        }
    }
    let blobs_root = backup_dir.join("blobs");
    if let Ok(shards) = std::fs::read_dir(&blobs_root) {
        for shard in shards.flatten() {
            if !shard.path().is_dir() {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(shard.path()) {
                for e in entries.flatten() {
                    if e.file_name().to_string_lossy().ends_with(".hsblob") {
                        stats.blob_count += 1;
                        stats.blob_bytes = stats
                            .blob_bytes
                            .saturating_add(e.metadata().map(|m| m.len()).unwrap_or(0));
                    }
                }
            }
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn back_up_and_restore_elsewhere_with_the_recovery_key() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["receipts"]);
        store
            .bootstrap_superuser("alex@example.com", "password123", Some("Alex"))
            .unwrap();
        store.put_setting("homestead_name", "Ellis Homestead").unwrap();
        store.create("receipts", Some("r1"), json!({"merchant": "Costco", "purchase_time": "2026-11-12T18:00:00Z", "total": {"amount": 1.0, "currency_code": "USD"}}), "superusers/alex").unwrap();
        let blob = store
            .put_blob(
                b"a photo of the kids",
                "image/jpeg",
                "household",
                "superusers/alex",
            )
            .unwrap();

        let mut out = Vec::new();
        assert!(
            store.write_backup(&mut out).is_err(),
            "needs a recovery key first"
        );
        let key = store.create_recovery_key().unwrap();
        assert_eq!(key.len(), 39);
        assert!(store
            .check_recovery_key(&key.to_lowercase().replace('-', " "))
            .unwrap());
        assert!(!store.check_recovery_key("AAAA-BBBB").unwrap());
        let info = store.write_backup(&mut out).unwrap();
        assert_eq!(info.files, 1);
        assert!(
            !out.windows(6).any(|w| w == b"Costco"),
            "nothing readable inside"
        );

        let fresh = Store::open_in_memory().unwrap();
        assert!(fresh
            .restore_backup(&mut out.as_slice(), "AAAA-BBBB-CCCC")
            .is_err());
        let mut cut = out.clone();
        cut.truncate(out.len() - 10);
        assert!(
            fresh.restore_backup(&mut cut.as_slice(), &key).is_err(),
            "a cut-off backup fails"
        );
        let mut flipped = out.clone();
        let i = flipped.len() / 2;
        flipped[i] ^= 1;
        assert!(
            fresh.restore_backup(&mut flipped.as_slice(), &key).is_err(),
            "a changed backup fails"
        );

        let info = fresh.restore_backup(&mut out.as_slice(), &key).unwrap();
        assert_eq!(info.homestead.as_deref(), Some("Ellis Homestead"));
        assert!(!fresh.needs_setup().unwrap());
        assert!(fresh.collection("receipts").is_ok());
        assert_eq!(
            fresh.get("receipts", "r1").unwrap().data["merchant"],
            "Costco"
        );
        assert_eq!(fresh.read_blob(&blob.id).unwrap().1, b"a photo of the kids");
        assert!(
            fresh.check_recovery_key(&key).unwrap(),
            "the same key still works"
        );
    }

    #[test]
    fn dynamic_collection_survives_backup_and_restore() {
        let store = Store::open_in_memory().unwrap();
        store
            .bootstrap_superuser("alex@example.com", "password123", Some("Alex"))
            .unwrap();
        store.put_setting("homestead_name", "Ellis Homestead").unwrap();
        let recipes_spec: crate::Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "description": "Family recipes",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {
                    "name": "ingredients",
                    "kind": "array",
                    "of": {
                        "kind": "object",
                        "fields": [
                            {"name": "item", "kind": "string", "required": true},
                            {"name": "qty", "kind": "string"}
                        ]
                    }
                }
            ]
        }))
        .unwrap();
        let registered = store
            .register_collection(&recipes_spec, "superusers/alex")
            .unwrap();
        store
            .create(
                "recipes",
                Some("chili"),
                json!({
                    "title": "Chili",
                    "ingredients": [{"item": "beans", "qty": "2 cans"}]
                }),
                "superusers/alex",
            )
            .unwrap();

        let key = store.create_recovery_key().unwrap();
        let mut out = Vec::new();
        store.write_backup(&mut out).unwrap();

        let fresh = Store::open_in_memory().unwrap();
        fresh.restore_backup(&mut out.as_slice(), &key).unwrap();

        assert_eq!(fresh.collection("recipes").unwrap(), registered);
        assert_eq!(
            fresh.get("recipes", "chili").unwrap().data["title"],
            "Chili"
        );
        assert!(fresh
            .create("recipes", None, json!({"title": "Soup", "bad_field": 1}), "superusers/alex")
            .is_err());
        fresh
            .create(
                "recipes",
                Some("soup"),
                json!({"title": "Soup", "ingredients": [{"item": "broth"}]}),
                "superusers/alex",
            )
            .unwrap();

        let legacy = Store::open_in_memory().unwrap();
        legacy
            .bootstrap_superuser("alex@example.com", "password123", Some("Alex"))
            .unwrap();
        legacy.put_setting("homestead_name", "Legacy Homestead").unwrap();
        legacy
            .conn()
            .execute_batch("DROP TABLE collections;")
            .unwrap();
        let legacy_key = legacy.create_recovery_key().unwrap();
        let mut legacy_out = Vec::new();
        legacy.write_backup(&mut legacy_out).unwrap();

        let restored_legacy = Store::open_in_memory().unwrap();
        restored_legacy
            .restore_backup(&mut legacy_out.as_slice(), &legacy_key)
            .unwrap();
        let colls = restored_legacy.collections().unwrap();
        assert_eq!(colls.len(), 1);
        assert_eq!(colls[0].name, "users");
    }

    #[test]
    fn verify_backup_checks_decryption_and_integrity() {
        let store = Store::open_in_memory().unwrap();
        store
            .bootstrap_superuser("alex@example.com", "password123", Some("Alex"))
            .unwrap();
        store.put_setting("homestead_name", "Ellis Homestead").unwrap();
        let key = store.create_recovery_key().unwrap();
        let mut out = Vec::new();
        store.write_backup(&mut out).unwrap();

        let info = verify_backup(&mut out.as_slice(), &key).unwrap();
        assert_eq!(info.homestead.as_deref(), Some("Ellis Homestead"));

        assert!(verify_backup(&mut out.as_slice(), "AAAA-BBBB-CCCC-DDDD").is_err());

        let mut cut = out.clone();
        cut.truncate(out.len().saturating_sub(16));
        assert!(verify_backup(&mut cut.as_slice(), &key).is_err());

        let mut flipped = out.clone();
        let idx = flipped.len() / 2;
        flipped[idx] ^= 0x01;
        assert!(verify_backup(&mut flipped.as_slice(), &key).is_err());
    }

    #[test]
    fn deduplicated_repo_backup_gc_portable_export_db_only_and_variants_excluded() {
        let repo = TempDirGuard(
            std::env::temp_dir().join(format!("homestead-repo-test-{}", crate::ids::random(10))),
        );
        std::fs::create_dir_all(&repo.0).unwrap();

        let store = Store::open_in_memory().unwrap();
        store
            .bootstrap_superuser("alex@example.com", "password123", Some("Alex"))
            .unwrap();
        store.put_setting("homestead_name", "Ellis Homestead").unwrap();
        let key = store.create_recovery_key().unwrap();

        // Store two large blobs (~2.5 MB total) + a cached thumbnail variant (must be excluded from backup!)
        let photo1_bytes = vec![0xABu8; 2 * 1024 * 1024];
        let photo2_bytes = vec![0xCDu8; 512 * 1024];
        let b1 = store
            .put_blob(&photo1_bytes, "image/jpeg", "household", "superusers/alex")
            .unwrap();
        let b2 = store
            .put_blob(&photo2_bytes, "image/jpeg", "household", "superusers/alex")
            .unwrap();
        let fake_variant_dir = store.blob_dir.join(".variants").join("ab");
        std::fs::create_dir_all(&fake_variant_dir).unwrap();
        std::fs::write(fake_variant_dir.join("cached_thumb.jpg"), b"regenerable").unwrap();

        // Snapshot 1: writes both blobs (new_blobs = 2, reused = 0), excludes .variants!
        let s1 = store
            .write_repo_backup(&repo.0, "homestead-20261128-010000.hsbackup", BackupBlobMode::Deduplicated)
            .unwrap();
        assert_eq!(s1.format, 2);
        assert_eq!(s1.files, 2);
        assert_eq!(s1.new_blobs, 2);
        assert_eq!(s1.reused_blobs, 0);
        // Snapshot file itself holds only SQLite + manifest (well under the 2.5 MB of blobs!)
        assert!(s1.snapshot_bytes < 1024 * 1024, "snapshot was {} bytes", s1.snapshot_bytes);

        // Snapshot 2: zero new photos -> 100% deduplicated!
        let s2 = store
            .write_repo_backup(&repo.0, "homestead-20261128-020000.hsbackup", BackupBlobMode::Deduplicated)
            .unwrap();
        assert_eq!(s2.files, 2);
        assert_eq!(s2.new_blobs, 0);
        assert_eq!(s2.reused_blobs, 2);
        assert_eq!(describe_repo(&repo.0).blob_count, 2);

        // Verify snapshot 2 checks both DB and both encrypted blobs!
        let ver = verify_backup_path(&repo.0.join("homestead-20261128-020000.hsbackup"), &key).unwrap();
        assert_eq!(ver.files, 2);

        // Delete photo 2, take snapshot 3, prune snapshots 1 & 2, and GC -> blob 2 freed!
        store.delete_blob(&b2.id).unwrap();
        let s3 = store
            .write_repo_backup(&repo.0, "homestead-20261128-030000.hsbackup", BackupBlobMode::Deduplicated)
            .unwrap();
        assert_eq!(s3.files, 1);
        assert_eq!(s3.new_blobs, 0);
        assert_eq!(s3.reused_blobs, 1);

        std::fs::remove_file(repo.0.join("homestead-20261128-010000.hsbackup")).unwrap();
        std::fs::remove_file(repo.0.join("homestead-20261128-020000.hsbackup")).unwrap();
        let gc = store
            .gc_backup_repo(
                &repo.0,
                &["homestead-20261128-030000.hsbackup".to_string()],
                Duration::ZERO,
            )
            .unwrap();
        assert!(!gc.aborted);
        assert_eq!(gc.removed_blobs, 1);
        assert_eq!(gc.live_blobs, 1);
        assert_eq!(describe_repo(&repo.0).blob_count, 1);

        // Restore directly from backup folder into a fresh Store
        let restored = Store::open_in_memory().unwrap();
        let rinfo = restored
            .restore_backup_from_path(&repo.0, None, &key)
            .unwrap();
        assert_eq!(rinfo.files, 1);
        assert_eq!(restored.read_blob(&b1.id).unwrap().1, photo1_bytes);
        assert!(restored.blob(&b2.id).is_err());

        // Portable V1 export from V2 snapshot works with single-stream restore_backup!
        let mut portable = Vec::new();
        let pinfo = store
            .export_portable_backup(
                &repo.0,
                "homestead-20261128-030000.hsbackup",
                &mut portable,
            )
            .unwrap();
        assert_eq!(pinfo.files, 1);
        assert!(portable.starts_with(b"HSBK1\n"));
        let restored_portable = Store::open_in_memory().unwrap();
        restored_portable
            .restore_backup(&mut portable.as_slice(), &key)
            .unwrap();
        assert_eq!(restored_portable.read_blob(&b1.id).unwrap().1, photo1_bytes);

        // Uploading a raw V2 deduplicated snapshot to single-file restore_backup gives a clear error
        let raw_v2 = std::fs::read(repo.0.join("homestead-20261128-030000.hsbackup")).unwrap();
        let err = Store::open_in_memory()
            .unwrap()
            .restore_backup(&mut raw_v2.as_slice(), &key)
            .unwrap_err();
        assert!(err.to_string().contains("deduplicated backup folder"), "{err}");

        // DB-only snapshot omits blobs AND restores cleanly via single-stream restore_backup!
        let s4 = store
            .write_repo_backup(&repo.0, "homestead-20261128-040000.hsbackup", BackupBlobMode::DbOnly)
            .unwrap();
        assert_eq!(s4.blob_mode, "db_only");
        assert_eq!(s4.files, 0);
        let raw_db_only = std::fs::read(repo.0.join("homestead-20261128-040000.hsbackup")).unwrap();
        let restored_db_only = Store::open_in_memory().unwrap();
        let db_info = restored_db_only
            .restore_backup(&mut raw_db_only.as_slice(), &key)
            .unwrap();
        assert_eq!(db_info.files, 0);
        assert_eq!(db_info.homestead.as_deref(), Some("Ellis Homestead"));

        // Corrupting a single blob in the repo causes verify_backup_path to fail cleanly!
        let blobs_root = repo.0.join("blobs");
        let mut corrupted = false;
        for shard in std::fs::read_dir(&blobs_root).unwrap().flatten() {
            for e in std::fs::read_dir(shard.path()).unwrap().flatten() {
                if e.file_name().to_string_lossy().ends_with(".hsblob") {
                    let mut bytes = std::fs::read(e.path()).unwrap();
                    let mid = bytes.len() / 2;
                    bytes[mid] ^= 0xFF;
                    std::fs::write(e.path(), &bytes).unwrap();
                    corrupted = true;
                }
            }
        }
        assert!(corrupted);
        assert!(verify_backup_path(&repo.0.join("homestead-20261128-030000.hsbackup"), &key).is_err());
    }
}

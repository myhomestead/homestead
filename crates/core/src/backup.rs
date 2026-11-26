//! Encrypted backups, restore, and the admin's recovery key.
//!
//! - The **recovery key** is shown to the admin once, to write down. It
//!   signs them back in if every device is lost, and it is the only way to
//!   open a backup. The hub keeps only an Argon2 hash of it.
//! - Backups are encrypted with a random **data key** the hub keeps, so it
//!   can back up on its own. Each backup carries that data key wrapped with
//!   a key derived from the recovery key, so a backup can be opened on a
//!   new computer with the recovery key and nothing else.
//!
//! File format:
//!
//! ```text
//! "HSBK1\n"  u32 header length  header JSON
//! chunks: u8 last  u32 length  XChaCha20-Poly1305 ciphertext
//! ```
//!
//! Each chunk's nonce is the header's 16-byte prefix plus a counter, with
//! the top bit set on the last chunk, and the header is authenticated with
//! every chunk. So chunks can't be reordered, dropped or cut off without
//! the restore failing. Inside is a simple archive: the database snapshot
//! and every file.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::store::Store;
use crate::{timefmt, Error, Result};

const MAGIC: &[u8] = b"HSBK1\n";
const CHUNK: usize = 1 << 20;
const MAX_HEADER: usize = 64 * 1024;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

fn crypto(e: impl std::fmt::Display) -> Error {
    Error::Internal(format!("encryption: {e}"))
}

fn io(e: std::io::Error) -> Error {
    Error::Internal(format!("backup file: {e}"))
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Header {
    pub format: u32,
    pub create_time: String,
    pub homestead: Option<String>,
    /// The data key, wrapped with the recovery key.
    pub wrapped_key: String,
    pub nonce_prefix: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupInfo {
    pub create_time: String,
    pub homestead: Option<String>,
    pub files: usize,
    pub bytes: u64,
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

    /// Writes an encrypted backup of everything: the database and every
    /// file. Needs a recovery key, since that's what opens it.
    pub fn write_backup(&self, out: &mut impl Write) -> Result<BackupInfo> {
        let wrapped = self.setting("backup_key_wrapped")?.ok_or_else(|| {
            Error::FailedPrecondition("make a recovery key first; it's what opens backups".into())
        })?;
        let data_key = self.data_key()?;
        let snapshot =
            std::env::temp_dir().join(format!("homestead-snapshot-{}.db", crate::ids::random(12)));
        self.conn()
            .execute("VACUUM INTO ?1", [snapshot.to_string_lossy()])?;
        if let Ok(snap_conn) = rusqlite::Connection::open(&snapshot) {
            let _ = crate::ai::scrub_legacy_steward_key_conn(&snap_conn);
        }
        let result = (|| {
            let mut prefix = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut prefix);
            let header = Header {
                format: 1,
                create_time: timefmt::now(),
                homestead: self.setting("homestead_name")?,
                wrapped_key: wrapped,
                nonce_prefix: b64().encode(prefix),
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
            for (rel, path) in walk(&self.blob_dir)? {
                bytes += entry(&mut w, &format!("files/{rel}"), &path)?;
                files += 1;
            }
            for app in self.apps()?.into_iter().filter(|a| a.version.is_some()) {
                let app_dir = self.app_dir(&app.id);
                if app_dir.is_dir() {
                    for rel in crate::app_disk::list_file_paths_in_dir(&app_dir)? {
                        if let Ok(full) = crate::app_disk::safe_resolve_app_file(&app_dir, &rel) {
                            if full.is_file() {
                                bytes +=
                                    entry(&mut w, &format!("apps/{}/{rel}", app.id), &full)?;
                                files += 1;
                            }
                        }
                    }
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

    /// Replaces this store's contents with a backup's: the database and
    /// every file. Used on a new computer, before setup.
    pub fn restore_backup(&self, input: &mut impl Read, recovery: &str) -> Result<BackupInfo> {
        let tmp =
            std::env::temp_dir().join(format!("homestead-restore-{}", crate::ids::random(12)));
        std::fs::create_dir_all(&tmp).map_err(io)?;
        let result = (|| {
            let (header, files, bytes) = unpack(input, recovery, &tmp)?;
            let db = tmp.join("homestead.db");
            if !db.exists() {
                return Err(Error::invalid("this backup has no database"));
            }
            {
                let mut conn = self.conn();
                conn.restore(
                    rusqlite::DatabaseName::Main,
                    &db,
                    None::<fn(rusqlite::backup::Progress)>,
                )?;
                crate::store::ensure_schema(&conn)?;
            }
            self.clear_ai_secret_after_restore();
            self.clear_source_secrets_after_restore();
            let _ = self.put_setting(crate::app_disk::APPS_DIR_SETTING, "");
            for (rel, path) in walk(&tmp.join("files"))? {
                let dest = self.blob_dir.join(&rel);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(io)?;
                }
                std::fs::copy(&path, &dest).map_err(io)?;
            }
            let restored_apps_dir = self.apps_dir();
            for (rel, path) in walk(&tmp.join("apps"))? {
                let dest = restored_apps_dir.join(&rel);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(io)?;
                }
                std::fs::copy(&path, &dest).map_err(io)?;
            }
            self.ensure_apps_on_disk()?;
            Ok(BackupInfo {
                create_time: header.create_time,
                homestead: header.homestead,
                files,
                bytes,
            })
        })();
        let _ = std::fs::remove_dir_all(&tmp);
        result
    }
}

/// Reads a backup's header without opening it.
pub fn read_header(input: &mut impl Read) -> Result<Header> {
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
    serde_json::from_slice(&bytes).map_err(|_| Error::invalid("this backup's header is damaged"))
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Decrypts a backup into an isolated temporary directory and runs SQLite's
/// `PRAGMA integrity_check` on the unpacked database without touching any live
/// store. The temporary directory is always removed before returning.
pub fn verify_backup(input: &mut impl Read, recovery: &str) -> Result<BackupInfo> {
    let tmp = TempDirGuard(
        std::env::temp_dir().join(format!("homestead-verify-{}", crate::ids::random(12))),
    );
    std::fs::create_dir_all(&tmp.0).map_err(io)?;
    let (header, files, bytes) = unpack(input, recovery, &tmp.0)?;
    let db = tmp.0.join("homestead.db");
    if !db.exists() {
        return Err(Error::invalid("this backup has no database"));
    }
    {
        let conn = rusqlite::Connection::open_with_flags(
            &db,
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
            let val = row
                .map_err(|e| Error::invalid(format!("database integrity check failed: {e}")))?;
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
    }
    Ok(BackupInfo {
        create_time: header.create_time,
        homestead: header.homestead,
        files,
        bytes,
    })
}

fn unpack(input: &mut impl Read, recovery: &str, dir: &Path) -> Result<(Header, usize, u64)> {
    let header = read_header(input)?;
    if header.format != 1 {
        return Err(Error::invalid(
            "this backup is from a newer Homestead; update first",
        ));
    }
    let aad = serde_json::to_vec(&header).map_err(|e| Error::Internal(e.to_string()))?;
    let data_key = unwrap(&header.wrapped_key, recovery)?;
    let prefix: [u8; 16] = b64()
        .decode(&header.nonce_prefix)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| Error::invalid("this backup's header is damaged"))?;
    let mut r = Opener {
        input,
        cipher: XChaCha20Poly1305::new(&data_key.into()),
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
        let safe = !name.is_empty()
            && !name.starts_with('/')
            && name
                .split('/')
                .all(|s| !s.is_empty() && s != "." && s != "..");
        if !safe {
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
        if name != "homestead.db" {
            files += 1;
        }
        bytes += size;
    }
    if !r.at_end()? {
        return Err(Error::invalid("this backup has data after its end"));
    }
    Ok((header, files, bytes))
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
    fn at_end(&mut self) -> Result<bool> {
        let mut extra = [0u8; 1];
        Ok(self.done && self.at == self.buf.len() && self.input.read(&mut extra).map_err(io)? == 0)
    }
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

/// Files under `dir`, with paths relative to it.
fn walk(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries {
            let p = e.map_err(io)?.path();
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
    Ok(
        json!({"create_time": header.create_time, "homestead": header.homestead, "size_bytes": size}),
    )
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
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store.create("receipts", Some("r1"), json!({"merchant": "Costco", "purchase_time": "2026-11-12T18:00:00Z", "total": {"amount": 1.0, "currency_code": "USD"}}), "people/alex").unwrap();
        let blob = store
            .put_blob(
                b"a photo of the kids",
                "image/jpeg",
                "household",
                "people/alex",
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
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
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
            .register_collection(&recipes_spec, "people/alex")
            .unwrap();
        store
            .create(
                "recipes",
                Some("chili"),
                json!({
                    "title": "Chili",
                    "ingredients": [{"item": "beans", "qty": "2 cans"}]
                }),
                "people/alex",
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
        // Validation uses the restored dynamic schema
        assert!(fresh
            .create("recipes", None, json!({"title": "Soup", "bad_field": 1}), "people/alex")
            .is_err());
        fresh
            .create(
                "recipes",
                Some("soup"),
                json!({"title": "Soup", "ingredients": [{"item": "broth"}]}),
                "people/alex",
            )
            .unwrap();

        // Also verify restoring a legacy backup missing the `collections` table re-initializes it cleanly
        let legacy = Store::open_in_memory().unwrap();
        legacy
            .complete_setup("Legacy Homestead", "alex", "Alex")
            .unwrap();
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
        assert_eq!(colls[0].name, "people");
    }

    #[test]
    fn verify_backup_checks_decryption_and_integrity() {
        let store = Store::open_in_memory().unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        let key = store.create_recovery_key().unwrap();
        let mut out = Vec::new();
        store.write_backup(&mut out).unwrap();

        let info = verify_backup(&mut out.as_slice(), &key).unwrap();
        assert_eq!(info.homestead.as_deref(), Some("Ellis Homestead"));

        // Wrong key fails cleanly.
        assert!(verify_backup(&mut out.as_slice(), "AAAA-BBBB-CCCC-DDDD").is_err());

        // Truncated backup fails cleanly.
        let mut cut = out.clone();
        cut.truncate(out.len().saturating_sub(16));
        assert!(verify_backup(&mut cut.as_slice(), &key).is_err());

        // Tampered ciphertext fails cleanly.
        let mut flipped = out.clone();
        let idx = flipped.len() / 2;
        flipped[idx] ^= 0x01;
        assert!(verify_backup(&mut flipped.as_slice(), &key).is_err());
    }

    #[test]
    fn source_secrets_are_excluded_from_backup_and_cleared_on_restore() {
        let dir = std::env::temp_dir().join(format!(
            "homestead-backup-src-secrets-{}",
            crate::ids::random(8)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db1 = dir.join("one.db");
        let db2 = dir.join("two.db");

        let store1 = Store::open(&db1).unwrap();
        store1
            .complete_setup("Secret Test Homestead", "alex", "Alex")
            .unwrap();
        let mut doc_files = crate::app::Files::new();
        for &(app_id, path, content) in crate::examples::EXAMPLES {
            if app_id == "documents" {
                doc_files.insert(path.to_string(), content.as_bytes().to_vec());
            }
        }
        store1.install_app(&doc_files, "people/alex").unwrap();
        let gmail_files = crate::examples::source_example_files("gmail").unwrap();
        store1.install_source(&gmail_files, "people/alex").unwrap();
        let pl = store1
            .create_pipeline(crate::ingest::NewPipeline {
                display_name: "Gmail".into(),
                source_id: "gmail".into(),
                target_app_id: "documents".into(),
                intake_handler_id: "intake".into(),
                config: serde_json::json!({}),
                defaults: serde_json::json!({}),
                folder_path: None,
                enabled: true,
                schedule_override: None,
            })
            .unwrap();
        store1
            .update_source_secrets(
                &pl.id,
                crate::ingest::SourceSecretsPatch {
                    oauth_refresh_token: Some(Some("super-secret-refresh-token".into())),
                    oauth_access_token: Some(Some("super-secret-access-token".into())),
                    api_key: Some(Some("super-secret-api-key".into())),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(store1.source_auth_status(&pl.id).connected);

        let key = store1.create_recovery_key().unwrap();
        let mut backup_bytes = Vec::new();
        store1.write_backup(&mut backup_bytes).unwrap();

        // Restore into a second store; verify backup did not carry secrets.
        let store2 = Store::open(&db2).unwrap();
        store2
            .restore_backup(&mut backup_bytes.as_slice(), &key)
            .unwrap();
        assert!(
            !store2.source_auth_status(&pl.id).connected,
            "OAuth refresh token must not be carried in backups"
        );
        assert!(
            store2.source_secrets(&pl.id).api_key.is_none(),
            "API key must not be carried in backups"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Backups, restore and the recovery key, over HTTP.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | New recovery key | `POST /v1/homestead:createRecoveryKey` | admins |
//! | Sign in with it | `POST /v1/sessions:recover {recovery_key}` | anyone (5 tries an hour) |
//! | Back up now | `POST /v1/homestead:backup` | admins |
//! | Backups | `GET /v1/backups`, `GET /v1/backups/{name}:download` | admins |
//! | Settings | `GET/PATCH /v1/homestead/backup-settings` `{enabled, folder, keep, suggested_folders}` | admins |
//! | Verify | `POST /v1/homestead:verifyBackup` `{recovery_key?}` | admins |
//! | Restore | `POST /v1/homestead:restore`, body = the backup, headers `X-Setup-Code` and `X-Recovery-Key` | a Homestead not yet set up |
//!
//! Backups run once a day while the hub runs, keeping the newest `keep`
//! (14 by default). The folder can be anywhere the hub can write, such as
//! an external drive or a synced folder; backups are encrypted, so a cloud
//! folder only ever holds ciphertext.

use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use homestead_core::Error;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const DAILY: Duration = Duration::from_secs(24 * 60 * 60);
const SUFFIX: &str = ".hsbackup";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CloudFolder {
    pub name: String,
    pub path: String,
}

const BACKUP_SUBDIR: &str = "Homestead Backups";

/// Detects standard cloud-synced folders under the current user's home
/// directory without creating any directories on disk.
pub fn detect_cloud_folders() -> Vec<CloudFolder> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    match home {
        Some(h) if !h.is_empty() => detect_cloud_folders_in(FsPath::new(&h)),
        _ => Vec::new(),
    }
}

/// Detects standard cloud-synced folders under `home`.
///
/// Only existing cloud base directories are returned, with `Homestead Backups`
/// appended as the suggested target path; this function never creates any
/// directory on disk.
pub fn detect_cloud_folders_in(home: &FsPath) -> Vec<CloudFolder> {
    let mut out = Vec::new();
    let mut push_if_dir = |name: &str, base: PathBuf| {
        if base.is_dir() {
            out.push(CloudFolder {
                name: name.to_string(),
                path: base.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
            });
        }
    };

    // iCloud Drive (macOS)
    push_if_dir(
        "iCloud Drive",
        home.join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs"),
    );

    // Dropbox (macOS, Windows, Linux)
    push_if_dir("Dropbox", home.join("Dropbox"));

    // Google Drive (direct folder + macOS CloudStorage mounts)
    push_if_dir("Google Drive", home.join("Google Drive"));
    let cloud_storage = home.join("Library").join("CloudStorage");
    if cloud_storage.is_dir() {
        let mut google_dirs: Vec<PathBuf> = std::fs::read_dir(&cloud_storage)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                let path = e.path();
                if s.starts_with("GoogleDrive-") && path.is_dir() {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        google_dirs.sort();
        for dir in google_dirs {
            push_if_dir("Google Drive", dir);
        }
    }

    // OneDrive (direct folder + macOS CloudStorage mounts)
    push_if_dir("OneDrive", home.join("OneDrive"));
    if cloud_storage.is_dir() {
        let mut onedrive_dirs: Vec<PathBuf> = std::fs::read_dir(&cloud_storage)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name();
                let s = name.to_string_lossy();
                let path = e.path();
                if s.starts_with("OneDrive-") && path.is_dir() {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        onedrive_dirs.sort();
        for dir in onedrive_dirs {
            push_if_dir("OneDrive", dir);
        }
    }

    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Empty means `<db>.backups`.
    #[serde(default)]
    pub folder: String,
    #[serde(default = "fourteen")]
    pub keep: usize,
}

fn yes() -> bool {
    true
}

fn fourteen() -> usize {
    14
}

fn settings(hub: &Hub) -> homestead_core::Result<Settings> {
    Ok(hub
        .store
        .setting("backup_settings")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Settings {
            enabled: true,
            folder: String::new(),
            keep: 14,
        }))
}

fn folder(hub: &Hub, s: &Settings) -> PathBuf {
    if s.folder.is_empty() {
        hub.store.default_backup_dir()
    } else {
        PathBuf::from(&s.folder)
    }
}

/// Backs up once a day, an hour after the hub starts and then daily.
pub fn start(hub: Arc<Hub>) {
    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let first = tokio::time::Instant::now() + Duration::from_secs(60 * 60);
        let mut tick = tokio::time::interval_at(first, DAILY);
        loop {
            tick.tick().await;
            let Some(hub) = weak.upgrade() else { break };
            let _ = tokio::task::spawn_blocking(move || {
                let ready = hub.store.has_recovery_key().unwrap_or(false)
                    && settings(&hub).is_ok_and(|s| s.enabled);
                if ready {
                    if let Err(e) = back_up(&hub) {
                        crate::proposals::tell_admins(
                            &hub,
                            &format!("Last night's backup didn't work: {e}"),
                        );
                    }
                }
            })
            .await;
        }
    });
}

/// Writes a backup to the folder and keeps the newest `keep`.
pub fn back_up(hub: &Hub) -> homestead_core::Result<Value> {
    let s = settings(hub)?;
    let dir = folder(hub, &s);
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::FailedPrecondition(format!("can't use {}: {e}", dir.display())))?;
    let name = format!(
        "homestead-{}{SUFFIX}",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    );
    let tmp = dir.join(format!("{name}.partial"));
    let info = {
        let file = std::fs::File::create(&tmp).map_err(|e| {
            Error::FailedPrecondition(format!("can't write to {}: {e}", dir.display()))
        })?;
        let mut w = std::io::BufWriter::new(file);
        let info = hub.store.write_backup(&mut w);
        if info.is_err() {
            drop(w);
            let _ = std::fs::remove_file(&tmp);
        }
        info?
    };
    std::fs::rename(&tmp, dir.join(&name)).map_err(|e| Error::Internal(e.to_string()))?;
    let mut all = list_files(&dir);
    all.sort();
    while all.len() > s.keep.max(1) {
        let _ = std::fs::remove_file(dir.join(all.remove(0)));
    }
    hub.store
        .put_setting("last_backup_time", &info.create_time)?;
    Ok(
        json!({"name": name, "path": format!("backups/{name}"), "files": info.files, "bytes": info.bytes, "create_time": info.create_time}),
    )
}

fn list_files(dir: &FsPath) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("homestead-") && n.ends_with(SUFFIX))
                .collect()
        })
        .unwrap_or_default()
}

fn latest_backup_file(dir: &FsPath) -> Option<String> {
    let mut names = list_files(dir);
    if !names.is_empty() {
        names.sort();
        return names.pop();
    }
    let mut any: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(SUFFIX) {
                let mtime = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((mtime, name))
            } else {
                None
            }
        })
        .collect();
    any.sort();
    any.pop().map(|(_, n)| n)
}

pub async fn create_recovery_key(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let h = hub.clone();
    let key = tokio::task::spawn_blocking(move || h.store.create_recovery_key())
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    hub.store
        .log_auth(&who.path(), "recovery_key.create", "homestead")?;
    ok_json(json!({
        "recovery_key": key,
        "note": "Write this down and keep it somewhere safe. It's shown only now. It signs you back in if you lose every device, and it's the only way to open a backup.",
    }))
}

/// `POST /v1/sessions:recover`: the recovery key signs in the first admin.
/// Blocked over the public front door by default unless `allow_remote_recovery`
/// is explicitly enabled (`"true"`).
pub(crate) fn recover(
    hub: &Hub,
    client_ip: &str,
    via_front_door: bool,
    body: &Value,
) -> ApiResult {
    if via_front_door
        && hub
            .store
            .setting("allow_remote_recovery")?
            .as_deref()
            != Some("true")
    {
        return Err(ApiError(Error::PermissionDenied(
            "recovery key sign-in only works on this computer or home Wi-Fi".into(),
        )));
    }
    hub.limiter_check(&format!("recover:{client_ip}"), 5, Duration::from_secs(60 * 60))?;
    hub.limiter_check("recover-global", 100, Duration::from_secs(60 * 60))?;
    let key = body
        .get("recovery_key")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("recovery_key is required")))?;
    if !hub.store.check_recovery_key(key)? {
        hub.store
            .log_auth("unknown", "recovery.fail", "homestead")?;
        crate::proposals::tell_admins(
            hub,
            "Someone tried an incorrect recovery key to sign in to your Homestead.",
        );
        return Err(ApiError(Error::PermissionDenied(
            "that recovery key isn't right".into(),
        )));
    }
    let admin = hub
        .store
        .list(
            "people",
            &homestead_core::ListParams {
                filter: Some(r#"role == "admin""#.into()),
                order_by: Some("create_time".into()),
                max_page_size: Some(1),
                ..Default::default()
            },
        )?
        .results
        .into_iter()
        .next()
        .ok_or_else(|| {
            ApiError(Error::FailedPrecondition(
                "there's no admin to sign in as".into(),
            ))
        })?;
    let person = admin.path();
    let session = hub.store.start_session(&person, Some("Recovery key"))?;
    hub.store
        .log_auth(&person, "session.start_recovery", &person)?;
    crate::proposals::tell_admins(
        hub,
        "Someone signed in with the recovery key. If it wasn't you, make a new one in Settings.",
    );
    if body.get("set_cookie").and_then(Value::as_bool) == Some(true) {
        let token = session.token.clone();
        return crate::auth::with_cookie(
            hub,
            &session,
            Some(&token),
            homestead_core::auth::SESSION_SECONDS,
        );
    }
    ok_json(session)
}

pub async fn backup_now(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let h = hub.clone();
    let out = tokio::task::spawn_blocking(move || back_up(&h))
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    ok_json(out)
}

pub async fn list(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let s = settings(&hub)?;
    let dir = folder(&hub, &s);
    let mut names = list_files(&dir);
    names.sort();
    names.reverse();
    let results: Vec<Value> = names
        .iter()
        .filter_map(|n| {
            let mut v = homestead_core::backup::describe(&dir.join(n)).ok()?;
            v["name"] = n.clone().into();
            v["path"] = format!("backups/{n}").into();
            Some(v)
        })
        .collect();
    ok_json(
        json!({"results": results, "folder": dir.to_string_lossy(), "last_backup_time": hub.store.setting("last_backup_time")?}),
    )
}

pub async fn download(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(name_method): Path<String>,
) -> Result<Response, ApiError> {
    who.require_admin()?;
    let name = name_method
        .strip_suffix(":download")
        .ok_or_else(|| ApiError(Error::NotFound("use :download".into())))?;
    if !name.starts_with("homestead-")
        || !name.ends_with(SUFFIX)
        || name.contains(['/', '\\'])
        || name.contains("..")
    {
        return Err(ApiError(Error::NotFound(format!(
            "backups/{name} not found"
        ))));
    }
    let path = folder(&hub, &settings(&hub)?).join(name);
    let file = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError(Error::NotFound(format!("backups/{name} not found"))))?;
    let len = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let body = Body::from_stream(tokio_util::io::ReaderStream::new(file));
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, len.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response())
}

pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    settings_json(&hub)
}

fn settings_json(hub: &Hub) -> ApiResult {
    let s = settings(hub)?;
    ok_json(json!({
        "path": "homestead/backup-settings",
        "enabled": s.enabled,
        "folder": folder(hub, &s).to_string_lossy(),
        "keep": s.keep,
        "recovery_key_set": hub.store.has_recovery_key()?,
        "last_backup_time": hub.store.setting("last_backup_time")?,
        "suggested_folders": detect_cloud_folders(),
    }))
}

pub async fn set_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let mut s = settings(&hub)?;
    if let Some(v) = body.get("enabled") {
        if !v.is_null() {
            let e = v
                .as_bool()
                .ok_or_else(|| ApiError(Error::invalid("enabled must be true or false")))?;
            s.enabled = e;
        }
    }
    if let Some(v) = body.get("keep") {
        if !v.is_null() {
            let k = v
                .as_i64()
                .ok_or_else(|| ApiError(Error::invalid("keep must be an integer between 1 and 365")))?;
            if !(1..=365).contains(&k) {
                return Err(ApiError(Error::invalid("keep must be 1-365")));
            }
            s.keep = k as usize;
        }
    }
    if let Some(v) = body.get("interval_hours") {
        if !v.is_null() {
            let h = v.as_i64().ok_or_else(|| {
                ApiError(Error::invalid("interval_hours must be an integer between 1 and 168"))
            })?;
            if !(1..=168).contains(&h) {
                return Err(ApiError(Error::invalid("interval_hours must be 1-168")));
            }
        }
    }
    if let Some(v) = body.get("folder") {
        if !v.is_null() {
            let f = v
                .as_str()
                .ok_or_else(|| ApiError(Error::invalid("folder must be a string")))?
                .trim();
            if !f.is_empty() {
                let p = FsPath::new(f);
                if !p.is_absolute()
                    || p.components().any(|c| matches!(c, Component::ParentDir))
                {
                    return Err(ApiError(Error::invalid(
                        "folder must be an existing folder, given as a full path",
                    )));
                }
                if p.is_dir() {
                    // Existing directory: ready to use.
                } else if p.exists() {
                    return Err(ApiError(Error::invalid(
                        "folder must be a directory, not a file",
                    )));
                } else if p.parent().is_some_and(|parent| parent.is_dir()) {
                    std::fs::create_dir(p).map_err(|e| {
                        ApiError(Error::invalid(format!(
                            "can't create backup folder {}: {e}",
                            p.display()
                        )))
                    })?;
                } else {
                    return Err(ApiError(Error::invalid(
                        "folder must be an existing folder (or inside an existing parent folder), given as a full path",
                    )));
                }
            }
            s.folder = f.to_string();
        }
    }
    hub.store.put_setting(
        "backup_settings",
        &serde_json::to_string(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?,
    )?;
    hub.store.log_auth(
        &who.path(),
        "backup_settings.update",
        "homestead/backup-settings",
    )?;
    settings_json(&hub)
}

/// `POST /v1/homestead:verifyBackup`: verifies the latest backup file without
/// touching the live database. Without `recovery_key`, validates the file
/// exists, is non-empty, and has a valid encrypted header; with `recovery_key`,
/// performs an isolated full decryption and SQLite `PRAGMA integrity_check`.
pub async fn verify_backup(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let recovery_key: Option<String> = if body.is_empty() {
        None
    } else {
        let parsed = crate::parse_json(&body)?;
        match parsed.get("recovery_key") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Some(_) => {
                return Err(ApiError(Error::invalid("recovery_key must be a string")));
            }
        }
    };

    let h = hub.clone();
    let result = tokio::task::spawn_blocking(move || verify_latest_sync(&h, recovery_key.as_deref()))
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    ok_json(result)
}

fn verify_latest_sync(hub: &Hub, recovery_key: Option<&str>) -> Value {
    let dir = match settings(hub) {
        Ok(s) => folder(hub, &s),
        Err(e) => {
            return json!({
                "ok": false,
                "backup_name": "",
                "size_bytes": 0,
                "decrypted_ok": false,
                "detail": format!("Could not load backup settings: {e}"),
            });
        }
    };
    let Some(name) = latest_backup_file(&dir) else {
        return json!({
            "ok": false,
            "backup_name": "",
            "size_bytes": 0,
            "decrypted_ok": false,
            "detail": "No backup file found yet. Run a backup first.",
        });
    };
    let path = dir.join(&name);
    let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    if size_bytes == 0 {
        return json!({
            "ok": false,
            "backup_name": name,
            "size_bytes": 0,
            "decrypted_ok": false,
            "detail": "Latest backup file is empty or unreadable.",
        });
    }

    let header = match std::fs::File::open(&path) {
        Ok(f) => homestead_core::backup::read_header(&mut std::io::BufReader::new(f)),
        Err(e) => {
            return json!({
                "ok": false,
                "backup_name": name,
                "size_bytes": size_bytes,
                "decrypted_ok": false,
                "detail": format!("Could not open backup file: {e}"),
            });
        }
    };
    let header = match header {
        Ok(h) => h,
        Err(e) => {
            return json!({
                "ok": false,
                "backup_name": name,
                "size_bytes": size_bytes,
                "decrypted_ok": false,
                "detail": format!("Backup header check failed: {e}"),
            });
        }
    };
    if header.format != 1 {
        return json!({
            "ok": false,
            "backup_name": name,
            "size_bytes": size_bytes,
            "decrypted_ok": false,
            "detail": format!("Unsupported backup format version {}.", header.format),
        });
    }

    let Some(key) = recovery_key else {
        return json!({
            "ok": true,
            "backup_name": name,
            "size_bytes": size_bytes,
            "decrypted_ok": false,
            "detail": "Latest backup file exists and has a valid encrypted header.",
        });
    };

    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) => {
            return json!({
                "ok": false,
                "backup_name": name,
                "size_bytes": size_bytes,
                "decrypted_ok": false,
                "detail": format!("Could not open backup file: {e}"),
            });
        }
    };
    match homestead_core::backup::verify_backup(&mut std::io::BufReader::new(file), key) {
        Ok(_) => json!({
            "ok": true,
            "backup_name": name,
            "size_bytes": size_bytes,
            "decrypted_ok": true,
            "detail": "Backup decrypted and database integrity check passed.",
        }),
        Err(e) => json!({
            "ok": false,
            "backup_name": name,
            "size_bytes": size_bytes,
            "decrypted_ok": false,
            "detail": format!("Backup verification failed: {e}"),
        }),
    }
}

/// `POST /v1/homestead:restore`: on a new computer, before setup, bring a
/// Homestead back from a backup. The body is the backup file.
pub async fn restore(State(hub): State<AppState>, headers: HeaderMap, body: Body) -> ApiResult {
    hub.limiter_check("setup", 10, Duration::from_secs(600))?;
    let text = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    hub.check_setup_code(&text("x-setup-code"))?;
    let key = text("x-recovery-key");
    if key.is_empty() {
        return Err(ApiError(Error::invalid(
            "send the recovery key in X-Recovery-Key",
        )));
    }
    let tmp = std::env::temp_dir().join(format!(
        "homestead-upload-{}",
        homestead_core::ids::random(12)
    ));
    let result = async {
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        let mut stream = body.into_data_stream();
        use futures_util::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| ApiError(Error::invalid(format!("upload failed: {e}"))))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        }
        file.flush()
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        drop(file);
        let (h, path) = (hub.clone(), tmp.clone());
        let info = tokio::task::spawn_blocking(move || {
            let mut f = std::fs::File::open(&path)?;
            h.store
                .restore_backup(&mut std::io::BufReader::new(&mut f), &key)
                .map_err(std::io::Error::other)
        })
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        info.map_err(
            |e| match e.into_inner().and_then(|b| b.downcast::<Error>().ok()) {
                Some(err) => ApiError(*err),
                None => ApiError(Error::Internal("restore failed".into())),
            },
        )
    }
    .await;
    let _ = tokio::fs::remove_file(&tmp).await;
    let info = result?;
    hub.finish_setup();
    hub.store
        .log_auth("restore", "homestead.restore", "homestead")?;
    ok_json(json!({"restored": info}))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "homestead-cloud-detect-{label}-{}",
                homestead_core::ids::random(10)
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detect_cloud_folders_in_finds_all_standard_providers_without_creating_leaf_dirs() {
        let home = TestDir::new("all");
        let icloud = home
            .0
            .join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs");
        let dropbox = home.0.join("Dropbox");
        let gdrive = home.0.join("Google Drive");
        let gdrive_cs = home
            .0
            .join("Library")
            .join("CloudStorage")
            .join("GoogleDrive-alex@example.com");
        let onedrive = home.0.join("OneDrive");
        let onedrive_cs = home
            .0
            .join("Library")
            .join("CloudStorage")
            .join("OneDrive-Personal");
        let unrelated = home
            .0
            .join("Library")
            .join("CloudStorage")
            .join("Box-Personal");

        for dir in [
            &icloud,
            &dropbox,
            &gdrive,
            &gdrive_cs,
            &onedrive,
            &onedrive_cs,
            &unrelated,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        // A regular file named GoogleDrive-notadir should be ignored.
        std::fs::write(
            home.0
                .join("Library")
                .join("CloudStorage")
                .join("GoogleDrive-notadir"),
            b"not a dir",
        )
        .unwrap();

        let found = detect_cloud_folders_in(&home.0);
        assert_eq!(
            found,
            vec![
                CloudFolder {
                    name: "iCloud Drive".into(),
                    path: icloud.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
                },
                CloudFolder {
                    name: "Dropbox".into(),
                    path: dropbox.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
                },
                CloudFolder {
                    name: "Google Drive".into(),
                    path: gdrive.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
                },
                CloudFolder {
                    name: "Google Drive".into(),
                    path: gdrive_cs.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
                },
                CloudFolder {
                    name: "OneDrive".into(),
                    path: onedrive.join(BACKUP_SUBDIR).to_string_lossy().into_owned(),
                },
                CloudFolder {
                    name: "OneDrive".into(),
                    path: onedrive_cs
                        .join(BACKUP_SUBDIR)
                        .to_string_lossy()
                        .into_owned(),
                },
            ]
        );

        // Must NEVER create the leaf "Homestead Backups" directories on read!
        for item in &found {
            assert!(
                !FsPath::new(&item.path).exists(),
                "detect_cloud_folders_in must not create {}",
                item.path
            );
        }
    }

    #[test]
    fn detect_cloud_folders_in_empty_home_returns_empty() {
        let home = TestDir::new("empty");
        assert!(detect_cloud_folders_in(&home.0).is_empty());
    }
}

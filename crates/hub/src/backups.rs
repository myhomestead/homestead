//! Backups, restore and the recovery key, over HTTP.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | New recovery key | `POST /v1/homestead:createRecoveryKey` | admins |
//! | Sign in with it | `POST /v1/sessions:recover {recovery_key}` | anyone (5 tries an hour) |
//! | Back up now | `POST /v1/homestead:backup` | admins |
//! | Backups | `GET /v1/backups`, `GET /v1/backups/{name}:download` | admins |
//! | Settings | `GET/PATCH /v1/homestead/backup-settings` `{enabled, folder, keep}` | admins |
//! | Restore | `POST /v1/homestead:restore`, body = the backup, headers `X-Setup-Code` and `X-Recovery-Key` | a Homestead not yet set up |
//!
//! Backups run once a day while the hub runs, keeping the newest `keep`
//! (14 by default). The folder can be anywhere the hub can write, such as
//! an external drive or a synced folder; backups are encrypted, so a cloud
//! folder only ever holds ciphertext.

use std::path::PathBuf;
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

fn list_files(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("homestead-") && n.ends_with(SUFFIX))
                .collect()
        })
        .unwrap_or_default()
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
pub(crate) fn recover(hub: &Hub, client_ip: &str, body: &Value) -> ApiResult {
    hub.limiter_check(&format!("recover:{client_ip}"), 5, Duration::from_secs(60 * 60))?;
    hub.limiter_check("recover-global", 100, Duration::from_secs(60 * 60))?;
    let key = body
        .get("recovery_key")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("recovery_key is required")))?;
    if !hub.store.check_recovery_key(key)? {
        hub.store
            .log_auth("unknown", "recovery.fail", "homestead")?;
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
    if let Some(e) = body.get("enabled").and_then(Value::as_bool) {
        s.enabled = e;
    }
    if let Some(k) = body.get("keep").and_then(Value::as_u64) {
        if !(1..=365).contains(&k) {
            return Err(ApiError(Error::invalid("keep must be 1-365")));
        }
        s.keep = k as usize;
    }
    if let Some(f) = body.get("folder").and_then(Value::as_str) {
        let f = f.trim();
        if !f.is_empty() {
            let p = std::path::Path::new(f);
            if !p.is_absolute() || !p.is_dir() {
                return Err(ApiError(Error::invalid(
                    "folder must be an existing folder, given as a full path",
                )));
            }
        }
        s.folder = f.to_string();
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

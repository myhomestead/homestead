//! Universal Household Inbox router, HTTP API, and Local Watched Folder scanner.
//!
//! Apps participate declaratively via `handlers[].inbox` in `manifest.json`.
//! Incoming text, URLs, or uploaded files (`blobs`) are routed to the single
//! best matching app (explicit hint → deterministic MIME match → `homestead.ai`),
//! invoking its QuickJS `inbox` handler and recording `created_records` for
//! 1-click Undo. Low-confidence or AI-off items land in `needs_review` for
//! 1-tap routing on the Home Screen.

use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use base64::Engine;
use homestead_core::app::InboxTrigger;
use homestead_core::inbox::{InboxItem, InboxSettings, InboxUpdate, NewInboxItem};
use homestead_core::{Error, Principal, Result, Role};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::auth::Auth;
use crate::{ok_json, ops, runtime, ApiError, ApiResult, AppState, Hub};

#[derive(Debug, Clone, Serialize)]
pub struct InboxCandidate {
    pub app_id: String,
    pub display_name: String,
    pub handler_id: String,
    pub description: String,
    pub mime_types: Vec<String>,
    pub examples: Vec<String>,
}

/// Lists all installed apps that declare an `inbox` handler.
pub fn candidates(hub: &Hub) -> Result<Vec<InboxCandidate>> {
    let mut out = Vec::new();
    for m in hub.store.installed_manifests()? {
        for h in &m.handlers {
            if let Some(ref inbox) = h.inbox {
                out.push(InboxCandidate {
                    app_id: m.id.clone(),
                    display_name: m.display_name.clone(),
                    handler_id: h.id.clone(),
                    description: inbox.description.clone(),
                    mime_types: inbox.mime_types.clone(),
                    examples: inbox.examples.clone(),
                });
            }
        }
    }
    Ok(out)
}

fn mime_matches(pattern: &str, actual: &str) -> bool {
    let pat = pattern.trim().to_ascii_lowercase();
    let act = actual
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if pat == "*/*" || pat == act {
        return true;
    }
    if let Some(prefix) = pat.strip_suffix("/*") {
        return act.starts_with(&format!("{prefix}/"));
    }
    false
}

fn candidate_matches_mime(c: &InboxCandidate, mime: Option<&str>, has_text: bool) -> bool {
    if c.mime_types.is_empty() {
        return true;
    }
    if let Some(m) = mime.filter(|s| !s.trim().is_empty()) {
        return c.mime_types.iter().any(|p| mime_matches(p, m));
    }
    if has_text {
        return c
            .mime_types
            .iter()
            .any(|p| mime_matches(p, "text/plain") || p == "*/*");
    }
    false
}

fn infer_mime_from_filename(name: &str) -> &'static str {
    let ext = FsPath::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "heic" => "image/heic",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        _ => "application/octet-stream",
    }
}

struct RouteDecision {
    app_id: String,
    handler_id: String,
    confidence: f64,
    reason: String,
}

fn pick_route(hub: &Hub, item: &InboxItem, list: &[InboxCandidate]) -> Option<RouteDecision> {
    if list.is_empty() {
        return None;
    }

    // 1. Explicit hint (either `hint` field or leading `#app-id` tag in text).
    let hint_raw = item
        .hint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            item.text
                .trim_start()
                .strip_prefix('#')
                .and_then(|rest| rest.split_whitespace().next())
        });
    if let Some(h) = hint_raw {
        let needle = h.trim_start_matches('#').to_ascii_lowercase();
        if let Some(c) = list.iter().find(|c| {
            c.app_id.eq_ignore_ascii_case(&needle)
                || c.display_name.eq_ignore_ascii_case(&needle)
        }) {
            return Some(RouteDecision {
                app_id: c.app_id.clone(),
                handler_id: c.handler_id.clone(),
                confidence: 1.0,
                reason: format!("Matched explicit hint \"{}\"", h),
            });
        }
    }

    // 2. Deterministic MIME match when exactly one installed handler accepts this item type.
    let has_text = !item.text.trim().is_empty();
    let compatible: Vec<&InboxCandidate> = list
        .iter()
        .filter(|c| candidate_matches_mime(c, item.mime_type.as_deref(), has_text))
        .collect();
    if compatible.len() == 1 {
        let c = compatible[0];
        return Some(RouteDecision {
            app_id: c.app_id.clone(),
            handler_id: c.handler_id.clone(),
            confidence: 0.85,
            reason: format!(
                "{} is the only installed app handling this item type",
                c.display_name
            ),
        });
    }

    // 3. Homestead-brokered AI classification across compatible candidates.
    let pool: Vec<&InboxCandidate> = if compatible.is_empty() {
        list.iter().collect()
    } else {
        compatible
    };
    let app_ids: Vec<Value> = pool.iter().map(|c| json!(c.app_id)).collect();
    let mut prompt = String::from("Installed Homestead apps that accept inbox items:\n");
    for c in &pool {
        prompt.push_str(&format!(
            "- app_id: \"{}\" ({})\n  description: {}\n",
            c.app_id, c.display_name, c.description
        ));
        if !c.mime_types.is_empty() {
            prompt.push_str(&format!("  mime_types: {}\n", c.mime_types.join(", ")));
        }
        if !c.examples.is_empty() {
            prompt.push_str(&format!("  examples: {}\n", c.examples.join(" | ")));
        }
    }
    prompt.push_str("\nIncoming item:\n");
    if let Some(ref f) = item.file_name {
        prompt.push_str(&format!("file_name: {f}\n"));
    }
    if let Some(ref m) = item.mime_type {
        prompt.push_str(&format!("mime_type: {m}\n"));
    }
    if !item.text.trim().is_empty() {
        let snippet: String = item.text.trim().chars().take(1200).collect();
        prompt.push_str(&format!("text: {snippet}\n"));
    }
    prompt.push_str(
        "\nPick the single best app_id, a confidence score from 0.0 to 1.0, and a brief reason.",
    );

    let schema = json!({
        "type": "object",
        "required": ["app_id", "confidence", "reason"],
        "properties": {
            "app_id": { "type": "string", "enum": app_ids },
            "confidence": { "type": "number" },
            "reason": { "type": "string" }
        }
    });
    let blobs = match (&item.blob, item.mime_type.as_deref()) {
        (Some(b), Some(m)) if m.starts_with("image/") => vec![b.clone()],
        _ => Vec::new(),
    };
    let data = crate::ai::classify_for_inbox(hub, &prompt, blobs, schema)?;
    let chosen_id = data["app_id"].as_str()?;
    let confidence = data["confidence"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0);
    let reason = data["reason"]
        .as_str()
        .unwrap_or("Matched by Homestead AI")
        .trim()
        .to_string();
    let cand = pool.iter().find(|c| c.app_id == chosen_id)?;
    Some(RouteDecision {
        app_id: cand.app_id.clone(),
        handler_id: cand.handler_id.clone(),
        confidence,
        reason,
    })
}

/// Runs the chosen app's `inbox` handler and captures any newly created record
/// paths in `created_records` for 1-click Undo.
pub fn dispatch_to_app(
    hub: &Arc<Hub>,
    item: &InboxItem,
    app_id: &str,
    handler_id: &str,
    confidence: Option<f64>,
    reason: Option<&str>,
) -> Result<InboxItem> {
    let before_seq = hub.store.latest_change_seq()?;
    let event = json!({
        "type": "inbox",
        "input": {
            "inbox_id": item.id,
            "text": item.text,
            "blob": item.blob,
            "file_name": item.file_name,
            "mime_type": item.mime_type,
            "hint": item.hint,
            "source": item.source,
            "submitted_by": item.submitted_by,
        }
    });
    let run = runtime::run_handler(hub, app_id, handler_id, event)?;
    let actor = format!("apps/{app_id}");
    let created = hub.store.records_created_since_seq(&actor, before_seq)?;
    if run.status != "succeeded" {
        return hub.store.update_inbox_item(
            &item.id,
            &InboxUpdate {
                status: "failed",
                routed_app: Some(app_id),
                routed_handler: Some(handler_id),
                suggested_app: Some(app_id),
                confidence,
                reason,
                created_records: Some(&created),
                error: run.error.as_deref().or(Some("inbox handler failed")),
            },
        );
    }
    hub.store.update_inbox_item(
        &item.id,
        &InboxUpdate {
            status: "routed",
            routed_app: Some(app_id),
            routed_handler: Some(handler_id),
            suggested_app: Some(app_id),
            confidence,
            reason,
            created_records: Some(&created),
            error: None,
        },
    )
}

/// Core ingestion + routing pipeline shared by `POST /v1/inbox` and the local
/// Watched Folder task.
pub fn ingest_and_route(hub: &Arc<Hub>, input: &NewInboxItem<'_>) -> Result<InboxItem> {
    let item = hub.store.create_inbox_item(input)?;
    let list = candidates(hub)?;
    if list.is_empty() {
        return hub.store.update_inbox_item(
            &item.id,
            &InboxUpdate {
                status: "needs_review",
                reason: Some("No installed apps declare an inbox handler yet"),
                ..Default::default()
            },
        );
    }
    let settings = hub.store.inbox_settings()?;
    match pick_route(hub, &item, &list) {
        Some(decision) if decision.confidence >= settings.auto_route_threshold => dispatch_to_app(
            hub,
            &item,
            &decision.app_id,
            &decision.handler_id,
            Some(decision.confidence),
            Some(&decision.reason),
        ),
        Some(decision) => hub.store.update_inbox_item(
            &item.id,
            &InboxUpdate {
                status: "needs_review",
                suggested_app: Some(&decision.app_id),
                confidence: Some(decision.confidence),
                reason: Some(&decision.reason),
                ..Default::default()
            },
        ),
        None => hub.store.update_inbox_item(
            &item.id,
            &InboxUpdate {
                status: "needs_review",
                reason: Some("Choose which app should handle this item"),
                ..Default::default()
            },
        ),
    }
}

fn require_household_member(who: &Principal) -> std::result::Result<String, ApiError> {
    match who {
        Principal::Person {
            id,
            role: Role::Admin | Role::Member,
        } => Ok(format!("people/{id}")),
        Principal::App { id, .. } if who.can(homestead_core::Access::Write, "blobs") => {
            Ok(format!("apps/{id}"))
        }
        _ => Err(ApiError(Error::PermissionDenied(
            "only household members can submit inbox items".into(),
        ))),
    }
}

#[derive(Deserialize, Default)]
pub struct SubmitQuery {
    pub file_name: Option<String>,
    pub hint: Option<String>,
    pub source: Option<String>,
}

/// `POST /v1/inbox`: accepts JSON (`{ text?, blob?, file_base64?, file_name?,
/// mime_type?, hint?, source? }`) OR a raw binary file body with `Content-Type`
/// and optional `?file_name=&hint=&source=` query params (for iOS Shortcuts!).
pub async fn submit(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    Query(q): Query<SubmitQuery>,
    body: axum::body::Bytes,
) -> ApiResult {
    let actor = require_household_member(&who)?;
    let ct = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json");
    let is_json = ct.to_ascii_lowercase().starts_with("application/json");

    let (text, blob_path, mime_type, file_name, hint, source) = if is_json {
        let val: Value = crate::parse_json(&body)?;
        let text = val["text"].as_str().unwrap_or("").trim().to_string();
        let file_name = val["file_name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(q.file_name);
        let mut mime_type = val["mime_type"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let hint = val["hint"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(q.hint);
        let source = val["source"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(q.source)
            .unwrap_or_else(|| "web".into());

        let blob_path = if let Some(b) = val["blob"].as_str().filter(|s| !s.is_empty()) {
            let id = b.strip_prefix("blobs/").unwrap_or(b);
            let meta = hub.store.blob(id)?;
            if mime_type.is_none() {
                mime_type = Some(meta.content_type);
            }
            Some(meta.path)
        } else if let Some(b64) = val["file_base64"].as_str().filter(|s| !s.is_empty()) {
            let raw = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .map_err(|e| ApiError(Error::invalid(format!("invalid file_base64: {e}"))))?;
            let ct_inferred = mime_type.clone().unwrap_or_else(|| {
                file_name
                    .as_deref()
                    .map(infer_mime_from_filename)
                    .unwrap_or("application/octet-stream")
                    .to_string()
            });
            mime_type = Some(ct_inferred.clone());
            let meta = hub.store.put_blob(&raw, &ct_inferred, "household", &actor)?;
            Some(meta.path)
        } else {
            None
        };
        (text, blob_path, mime_type, file_name, hint, source)
    } else {
        if body.is_empty() {
            return Err(ApiError(Error::invalid("inbox upload body is empty")));
        }
        let file_name = q.file_name.clone();
        let clean_ct = ct.split(';').next().unwrap_or("application/octet-stream").trim();
        let effective_ct = if clean_ct == "application/octet-stream" {
            file_name
                .as_deref()
                .map(infer_mime_from_filename)
                .unwrap_or("application/octet-stream")
        } else {
            clean_ct
        };
        let meta = hub
            .store
            .put_blob(&body, effective_ct, "household", &actor)?;
        (
            String::new(),
            Some(meta.path),
            Some(meta.content_type),
            file_name,
            q.hint,
            q.source.unwrap_or_else(|| "shortcut".into()),
        )
    };

    if text.is_empty() && blob_path.is_none() {
        return Err(ApiError(Error::invalid(
            "provide text, blob, or a file to submit to your Homestead Inbox",
        )));
    }

    let hub_clone = hub.clone();
    let item = tokio::task::spawn_blocking(move || {
        ingest_and_route(
            &hub_clone,
            &NewInboxItem {
                source: &source,
                text: &text,
                blob: blob_path.as_deref(),
                mime_type: mime_type.as_deref(),
                file_name: file_name.as_deref(),
                hint: hint.as_deref(),
                submitted_by: &actor,
            },
        )
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))??;

    ok_json(item)
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    pub status: Option<String>,
    pub max_page_size: Option<usize>,
}

/// `GET /v1/inbox`
pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    require_household_member(&who)?;
    let items = hub
        .store
        .list_inbox_items(q.status.as_deref(), q.max_page_size.unwrap_or(50))?;
    ok_json(json!({ "results": items }))
}

/// `GET /v1/inbox/handlers`
pub async fn list_handlers(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_household_member(&who)?;
    ok_json(json!({ "results": candidates(&hub)? }))
}

/// `POST /v1/inbox/{id}:route`, `:undo`, or `:dismiss`.
pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let actor = require_household_member(&who)?;
    let Some((id, action)) = id_method.split_once(':') else {
        return Err(ApiError(Error::NotFound(
            "use :route, :undo, or :dismiss".into(),
        )));
    };
    let item = hub.store.inbox_item(id)?;
    match action {
        "route" => {
            let val: Value = crate::parse_json(&body)?;
            let app_id = val["app_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError(Error::invalid("app_id is required")))?
                .to_string();
            let list = candidates(&hub)?;
            let cand = list
                .into_iter()
                .find(|c| {
                    c.app_id == app_id
                        && val["handler_id"]
                            .as_str()
                            .is_none_or(|h| h == c.handler_id)
                })
                .ok_or_else(|| {
                    ApiError(Error::NotFound(format!(
                        "apps/{app_id} does not declare an inbox handler"
                    )))
                })?;
            let hub_clone = hub.clone();
            let updated = tokio::task::spawn_blocking(move || {
                dispatch_to_app(
                    &hub_clone,
                    &item,
                    &cand.app_id,
                    &cand.handler_id,
                    Some(1.0),
                    Some(&format!("Routed manually by {actor}")),
                )
            })
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(updated)
        }
        "undo" => {
            for path in &item.created_records {
                if let Ok((coll, rec_id)) = ops::split_path(path) {
                    let _ = hub.store.delete(coll, rec_id, None, &actor);
                }
            }
            let updated = hub.store.update_inbox_item(
                &item.id,
                &InboxUpdate {
                    status: "undone",
                    routed_app: item.routed_app.as_deref(),
                    routed_handler: item.routed_handler.as_deref(),
                    suggested_app: item.suggested_app.as_deref(),
                    confidence: item.confidence,
                    reason: Some("Undone by user"),
                    created_records: Some(&item.created_records),
                    error: None,
                },
            )?;
            ok_json(updated)
        }
        "dismiss" => {
            let updated = hub.store.update_inbox_item(
                &item.id,
                &InboxUpdate {
                    status: "dismissed",
                    routed_app: item.routed_app.as_deref(),
                    routed_handler: item.routed_handler.as_deref(),
                    suggested_app: item.suggested_app.as_deref(),
                    confidence: item.confidence,
                    reason: Some("Dismissed"),
                    created_records: Some(&item.created_records),
                    error: None,
                },
            )?;
            ok_json(updated)
        }
        _ => Err(ApiError(Error::NotFound(
            "use :route, :undo, or :dismiss".into(),
        ))),
    }
}

/// `GET /v1/homestead/inbox-settings`
pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    if !who.is_admin() {
        return Err(ApiError(Error::PermissionDenied("admins only".into())));
    }
    let settings = hub.store.inbox_settings()?;
    let exists = !settings.watched_folder_path.is_empty()
        && FsPath::new(&settings.watched_folder_path).is_dir();
    ok_json(json!({
        "watched_folder_enabled": settings.watched_folder_enabled,
        "watched_folder_path": settings.watched_folder_path,
        "auto_route_threshold": settings.auto_route_threshold,
        "folder_exists": exists,
    }))
}

/// `PATCH /v1/homestead/inbox-settings`
pub async fn patch_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    if !who.is_admin() {
        return Err(ApiError(Error::PermissionDenied("admins only".into())));
    }
    let val: Value = crate::parse_json(&body)?;
    let mut cur = hub.store.inbox_settings()?;
    if let Some(v) = val["watched_folder_enabled"].as_bool() {
        cur.watched_folder_enabled = v;
    }
    if let Some(p) = val["watched_folder_path"].as_str() {
        cur.watched_folder_path = p.trim().to_string();
    }
    if let Some(t) = val["auto_route_threshold"].as_f64() {
        cur.auto_route_threshold = t;
    }
    if cur.watched_folder_enabled && !cur.watched_folder_path.is_empty() {
        let dir = PathBuf::from(&cur.watched_folder_path);
        validate_watched_folder_path(&dir)?;
        if !dir.exists() {
            std::fs::create_dir_all(&dir).map_err(|e| {
                ApiError(Error::invalid(format!(
                    "could not create watched folder {}: {e}",
                    dir.display()
                )))
            })?;
        }
    }
    let saved = hub.store.set_inbox_settings(cur)?;
    let exists =
        !saved.watched_folder_path.is_empty() && FsPath::new(&saved.watched_folder_path).is_dir();
    ok_json(json!({
        "watched_folder_enabled": saved.watched_folder_enabled,
        "watched_folder_path": saved.watched_folder_path,
        "auto_route_threshold": saved.auto_route_threshold,
        "folder_exists": exists,
    }))
}

fn validate_watched_folder_path(dir: &FsPath) -> Result<()> {
    let normalized = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if normalized.parent().is_none() {
        return Err(Error::invalid(
            "choose a dedicated subfolder for the watched inbox, not the filesystem root",
        ));
    }
    if let Ok(home) = std::env::var("HOME") {
        let home_path = std::fs::canonicalize(&home).unwrap_or_else(|_| PathBuf::from(&home));
        let forbidden = [
            home_path.clone(),
            home_path.join("Desktop"),
            home_path.join("Downloads"),
            home_path.join("Documents"),
        ];
        if forbidden.iter().any(|f| f == &normalized) {
            return Err(Error::invalid(
                "choose a dedicated subfolder (for example ~/Documents/Homestead Inbox) rather than your home, Desktop, Downloads, or Documents root",
            ));
        }
    }
    Ok(())
}

fn is_ignored_watched_file(name: &str) -> bool {
    name.starts_with('.')
        || name.ends_with(".tmp")
        || name.ends_with(".part")
        || name.ends_with(".crdownload")
        || name.ends_with(".download")
}

/// Scans the configured Watched Folder once, ingesting new files into the
/// Universal Inbox and moving processed originals to `<folder>/Processed/`.
pub fn scan_watched_folder_once(hub: &Arc<Hub>) -> Result<usize> {
    let settings: InboxSettings = hub.store.inbox_settings()?;
    if !settings.watched_folder_enabled || settings.watched_folder_path.is_empty() {
        return Ok(0);
    }
    let root = PathBuf::from(&settings.watched_folder_path);
    if !root.is_dir() {
        return Ok(0);
    }
    let processed_dir = root.join("Processed");
    let entries = match std::fs::read_dir(&root) {
        Ok(e) => e,
        Err(_) => return Ok(0),
    };
    let mut processed_count = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(file_name) = path.file_name().and_then(|s| s.to_str()).map(str::to_string) else {
            continue;
        };
        if is_ignored_watched_file(&file_name) {
            continue;
        }
        // Wait briefly for in-progress copies/scans to settle before ingesting.
        if let Ok(meta) = std::fs::metadata(&path) {
            if let Ok(modified) = meta.modified() {
                if modified.elapsed().is_ok_and(|d| d < Duration::from_millis(1500)) {
                    continue;
                }
            }
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.is_empty() || bytes.len() > homestead_core::blob::MAX_BLOB_BYTES {
            continue;
        }
        let sha256: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if hub.store.watched_hash_seen(&sha256)? {
            let _ = move_to_processed(&path, &processed_dir, &file_name);
            continue;
        }
        let mime = infer_mime_from_filename(&file_name);
        let blob = hub
            .store
            .put_blob(&bytes, mime, "household", "watched_folder")?;
        let text = if mime.starts_with("text/") {
            String::from_utf8_lossy(&bytes).chars().take(8000).collect()
        } else {
            String::new()
        };
        let item = ingest_and_route(
            hub,
            &NewInboxItem {
                source: "watched_folder",
                text: &text,
                blob: Some(&blob.path),
                mime_type: Some(mime),
                file_name: Some(&file_name),
                hint: None,
                submitted_by: "watched_folder",
            },
        )?;
        hub.store.mark_watched_hash(&sha256, &file_name, &item.id)?;
        let _ = move_to_processed(&path, &processed_dir, &file_name);
        processed_count += 1;
    }
    Ok(processed_count)
}

fn move_to_processed(src: &FsPath, processed_dir: &FsPath, file_name: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(processed_dir)?;
    let mut dst = processed_dir.join(file_name);
    if dst.exists() {
        let stem = FsPath::new(file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("file");
        let ext = FsPath::new(file_name)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let suffix = homestead_core::ids::random(6);
        let alt = if ext.is_empty() {
            format!("{stem}-{suffix}")
        } else {
            format!("{stem}-{suffix}.{ext}")
        };
        dst = processed_dir.join(alt);
    }
    std::fs::rename(src, &dst).or_else(|_| {
        std::fs::copy(src, &dst)?;
        std::fs::remove_file(src)
    })
}

/// Starts the background Local Watched Folder polling task (every 5 seconds).
pub fn start(hub: Arc<Hub>) {
    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            let Some(h) = weak.upgrade() else {
                break;
            };
            let _ = tokio::task::spawn_blocking(move || scan_watched_folder_once(&h)).await;
        }
    });
}

#[allow(dead_code)]
fn _assert_trigger_type(_: &InboxTrigger) {}

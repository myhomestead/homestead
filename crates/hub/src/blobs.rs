//! File uploads and downloads.
//!
//! | What | Route |
//! | --- | --- |
//! | Upload | `POST /v1/blobs?owner=` with the raw file as the body and its `Content-Type` |
//! | List | `GET /v1/blobs` |
//! | Metadata | `GET /v1/blobs/{id}` |
//! | Download | `GET /v1/blobs/{id}:download` |
//! | Delete | `DELETE /v1/blobs/{id}` |
//!
//! Downloads are served so a malicious upload can't run as a web page on
//! the hub's origin: `nosniff`, a sandboxing CSP, and anything but common
//! images, PDFs and plain text comes back as an attachment.

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::IntoResponse;
use homestead_core::{Access, Error, Principal};
use serde::Deserialize;
use serde_json::json;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

/// Types shown in the browser. Everything else downloads as a file.
const INLINE: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/heic",
    "image/avif",
    "application/pdf",
    "text/plain",
    "video/mp4",
    "audio/mpeg",
];

#[derive(Deserialize)]
pub struct UploadQuery {
    owner: Option<String>,
}

pub async fn upload(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let owner = q.owner.as_deref().unwrap_or("household");
    who.check(Access::Write, "blobs", Some(owner))?;
    if body.is_empty() {
        return Err(ApiError(Error::invalid("the upload is empty")));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream");
    ok_json(
        hub.store
            .put_blob(&body, content_type, owner, &who.path())?,
    )
}

#[derive(Deserialize)]
pub struct ListQuery {
    max_page_size: Option<i64>,
}

pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    who.check(Access::Read, "blobs", None)?;
    let owners = who.visible_owners();
    let blobs = hub
        .store
        .blobs(owners.as_deref(), q.max_page_size.unwrap_or(100))?;
    ok_json(json!({"results": blobs}))
}

fn visible(hub: &Hub, who: &Principal, id: &str, access: Access) -> Result<(), ApiError> {
    if access == Access::Read
        && crate::surfaces::share_allows_file(hub, who, &format!("blobs/{id}"))
    {
        return Ok(());
    }
    who.check(access, "blobs", None)?;
    let blob = hub.store.blob(id)?;
    if !who.can_see_owner(&blob.owner) {
        return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    /// For `<img src>` on app pages, which can't send headers. Only share
    /// and page tokens work here, and only for downloads.
    access_token: Option<String>,
}

/// `GET /v1/blobs/{id}` for metadata, `GET /v1/blobs/{id}:download` for bytes.
pub async fn get(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    Query(q): Query<DownloadQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let who = match (&q.access_token, id_method.ends_with(":download")) {
        (Some(t), true) if t.starts_with("hsv_") || t.starts_with("hsp_") => {
            hub.store.authenticate(t)?
        }
        _ => crate::auth::require_read(&hub, &headers)?,
    };
    match id_method.split_once(':') {
        None => {
            visible(&hub, &who, &id_method, Access::Read)?;
            ok_json(hub.store.blob(&id_method)?)
        }
        Some((id, "download")) => {
            visible(&hub, &who, id, Access::Read)?;
            let (blob, bytes) = hub.store.read_blob(id)?;
            let inline = INLINE.contains(&blob.content_type.as_str());
            let content_type = if inline {
                blob.content_type.as_str()
            } else {
                "application/octet-stream"
            };
            let mut res = bytes.into_response();
            let h = res.headers_mut();
            let set = |h: &mut axum::http::HeaderMap, name, value: &str| {
                if let Ok(v) = HeaderValue::from_str(value) {
                    h.insert(name, v);
                }
            };
            set(h, header::CONTENT_TYPE, content_type);
            set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
            set(
                h,
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'",
            );
            set(
                h,
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable",
            );
            set(h, header::ETAG, &format!("\"{}\"", blob.sha256));
            set(
                h,
                header::CONTENT_DISPOSITION,
                if inline { "inline" } else { "attachment" },
            );
            Ok(res)
        }
        Some((id, "inspect")) => {
            visible(&hub, &who, id, Access::Read)?;
            let derived = crate::preprocess::inspect_blob(&hub.store, &format!("blobs/{id}"), false)?;
            ok_json(derived)
        }
        Some((_, other)) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
) -> ApiResult {
    let (id, method) = id_method
        .split_once(':')
        .ok_or_else(|| ApiError(Error::NotFound(format!("unknown blob route {id_method}"))))?;
    match method {
        "reprocess" => {
            visible(&hub, &who, id, Access::Read)?;
            let derived = crate::preprocess::inspect_blob(&hub.store, &format!("blobs/{id}"), true)?;
            ok_json(derived)
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

pub async fn merge_to_pdf(
    State(hub): State<AppState>,
    Auth(who): Auth,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> ApiResult {
    who.check(Access::Read, "blobs", None)?;
    who.check(Access::Write, "blobs", Some("household"))?;
    let blobs: Vec<String> = serde_json::from_value(
        body.get("blobs").cloned().unwrap_or(serde_json::Value::Null),
    )
    .map_err(|_| ApiError(Error::invalid("blobs must be an array of blobs/<id> paths")))?;
    for path in &blobs {
        let id = path
            .strip_prefix("blobs/")
            .ok_or_else(|| ApiError(Error::invalid("blob paths must start with blobs/")))?;
        visible(&hub, &who, id, Access::Read)?;
    }
    let created = crate::preprocess::merge_blobs_to_pdf(&hub.store, &blobs, "household", &who.path())?;
    ok_json(created)
}

pub async fn split_pdf(
    State(hub): State<AppState>,
    Auth(who): Auth,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> ApiResult {
    who.check(Access::Read, "blobs", None)?;
    who.check(Access::Write, "blobs", Some("household"))?;
    let path = body
        .get("blob")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("blob path is required")))?;
    let id = path
        .strip_prefix("blobs/")
        .ok_or_else(|| ApiError(Error::invalid("blob path must start with blobs/")))?;
    visible(&hub, &who, id, Access::Read)?;
    let ranges: Vec<(u32, u32)> = serde_json::from_value(
        body.get("ranges").cloned().unwrap_or(serde_json::Value::Null),
    )
    .map_err(|_| ApiError(Error::invalid("ranges must be [[start, end], ...]")))?;
    let created =
        crate::preprocess::split_pdf_blob(&hub.store, path, &ranges, "household", &who.path())?;
    ok_json(json!({ "blobs": created }))
}

pub async fn export_zip(
    State(hub): State<AppState>,
    Auth(who): Auth,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> ApiResult {
    who.check(Access::Read, "blobs", None)?;
    let archive_name = body
        .get("archive_name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains('/') && !s.contains('\\'))
        .unwrap_or("homestead-archive.zip")
        .to_string();
    let entries_val = body
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| ApiError(Error::invalid("entries array is required")))?;
    let mut entries = Vec::with_capacity(entries_val.len());
    for entry in entries_val {
        let path_in_zip = entry
            .get("path_in_zip")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ApiError(Error::invalid("entry requires path_in_zip")))?
            .to_string();
        if let Some(blob_path) = entry.get("blob").and_then(serde_json::Value::as_str) {
            let id = blob_path
                .strip_prefix("blobs/")
                .ok_or_else(|| ApiError(Error::invalid("blob path must start with blobs/")))?;
            visible(&hub, &who, id, Access::Read)?;
            let (_, bytes) = hub.store.read_blob(id)?;
            entries.push(crate::preprocess::ZipEntryInput {
                path: path_in_zip,
                bytes,
            });
        } else if let Some(text) = entry.get("text_content").and_then(serde_json::Value::as_str) {
            entries.push(crate::preprocess::ZipEntryInput {
                path: path_in_zip,
                bytes: text.as_bytes().to_vec(),
            });
        } else {
            return Err(ApiError(Error::invalid(
                "each entry requires either blob or text_content",
            )));
        }
    }
    let zip_bytes = crate::preprocess::build_zip_archive(&entries)?;
    let mut res = zip_bytes.into_response();
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str("application/zip") {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{archive_name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Ok(v) = HeaderValue::from_str("nosniff") {
        h.insert(header::X_CONTENT_TYPE_OPTIONS, v);
    }
    Ok(res)
}

pub async fn delete(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    visible(&hub, &who, &id, Access::Write)?;
    hub.store.delete_blob(&id)?;
    ok_json(json!({}))
}

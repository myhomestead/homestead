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
        Some((_, other)) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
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

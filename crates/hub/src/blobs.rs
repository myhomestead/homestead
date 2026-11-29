//! File uploads, streaming downloads, HTTP Range support, and server-side
//! media variants (`thumb`, `view`, `poster`, `original`).
//!
//! | What | Route |
//! | --- | --- |
//! | Upload | `POST /v1/blobs?owner=` with the raw file streamed as the body and its `Content-Type` |
//! | List | `GET /v1/blobs` |
//! | Metadata | `GET /v1/blobs/{id}` |
//! | Download | `GET`/`HEAD /v1/blobs/{id}:download?variant=thumb\|view\|poster\|original&format=jpeg\|webp\|png` |
//! | Delete | `DELETE /v1/blobs/{id}` |
//!
//! Downloads are served so a malicious upload can't run as a web page on
//! the hub's origin: `nosniff`, a sandboxing CSP, and anything but common
//! images, videos, audio, PDFs, and plain text comes back as an attachment.

use std::io::SeekFrom;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt;
use homestead_core::access::app_blob_ceiling;
use homestead_core::blob::MAX_BLOB_BYTES;
use homestead_core::media::{self, OutputFormat, Variant};
use homestead_core::{Access, BlobDownloadAccess, Error, Principal, Role};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

/// Types shown inline in the browser/player. Everything else downloads as an attachment.
const INLINE: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/heic",
    "image/heif",
    "image/avif",
    "application/pdf",
    "text/plain",
    "video/mp4",
    "video/quicktime",
    "video/webm",
    "video/x-m4v",
    "audio/mpeg",
];

#[derive(Deserialize)]
pub struct UploadQuery {
    owner: Option<String>,
}

/// `POST /v1/blobs`: streams the upload straight to a temporary file on the
/// blob store's filesystem while incrementally hashing SHA-256 and enforcing
/// `MAX_BLOB_BYTES` without buffering the whole payload in RAM.
pub async fn upload(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult {
    let owner = q.owner.unwrap_or_else(|| "household".to_string());
    if !hub.store.authorize_blob_upload(&who, &owner)? {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't upload files",
            who.path()
        ))));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let creator = who.acting_person().unwrap_or_else(|| who.path());

    let tmp = hub.store.blob_temp_path()?;
    let stream_res: Result<(String, u64), ApiError> = async {
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        let mut hasher = Sha256::new();
        let mut total: u64 = 0;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|e| ApiError(Error::invalid(format!("upload failed: {e}"))))?;
            total = total.saturating_add(chunk.len() as u64);
            if total > MAX_BLOB_BYTES as u64 {
                return Err(ApiError(Error::invalid(format!(
                    "files can be at most {} MB",
                    MAX_BLOB_BYTES / (1024 * 1024)
                ))));
            }
            hasher.update(&chunk);
            file.write_all(&chunk)
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        }
        if total == 0 {
            return Err(ApiError(Error::invalid("the upload is empty")));
        }
        file.flush()
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        file.sync_all()
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        let sha256: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        Ok((sha256, total))
    }
    .await;

    let (sha256, total) = match stream_res {
        Ok(v) => v,
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
    };

    let h = hub.clone();
    let blob = tokio::task::spawn_blocking(move || {
        h.store
            .commit_temp_blob(&tmp, &sha256, total, &content_type, &owner, &creator)
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    ok_json(blob)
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
    match &who {
        Principal::Share { .. } => {
            return Err(ApiError(Error::PermissionDenied(
                "shared pages can't list files".into(),
            )));
        }
        Principal::App { scopes, .. } => {
            if !app_blob_ceiling(scopes).allows_read_referenced() {
                return Err(ApiError(Error::PermissionDenied(format!(
                    "{} can't list files",
                    who.path()
                ))));
            }
        }
        Principal::Person {
            role: Role::Guest, ..
        } => {
            let blobs = hub.store.visible_blobs(&who, q.max_page_size.unwrap_or(100))?;
            if blobs.is_empty() {
                return Err(ApiError(Error::PermissionDenied(
                    "guests only see files shared with them".into(),
                )));
            }
            return ok_json(json!({"results": blobs}));
        }
        Principal::Person { .. } => {}
    }
    let blobs = hub
        .store
        .visible_blobs(&who, q.max_page_size.unwrap_or(100))?;
    ok_json(json!({"results": blobs}))
}

fn authorize_read_download(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> Result<(homestead_core::Blob, BlobDownloadAccess), ApiError> {
    if crate::surfaces::share_allows_file(hub, who, &format!("blobs/{id}")) {
        let blob = hub.store.blob(id)?;
        return Ok((blob, BlobDownloadAccess::Original));
    }
    match who {
        Principal::Share { .. } => {
            return Err(ApiError(Error::PermissionDenied(
                "that shared page can't access this file".into(),
            )));
        }
        Principal::App { scopes, .. } => {
            if !app_blob_ceiling(scopes).allows_read_referenced() {
                return Err(ApiError(Error::PermissionDenied(format!(
                    "{} can't access files for that action",
                    who.path()
                ))));
            }
        }
        Principal::Person { .. } => {}
    }
    let blob = hub.store.blob(id)?;
    let level = hub.store.authorize_blob_download(who, &blob)?;
    if level == BlobDownloadAccess::Denied {
        return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
    }
    Ok((blob, level))
}

fn authorize_delete(hub: &Hub, who: &Principal, id: &str) -> Result<(), ApiError> {
    match who {
        Principal::Share { .. } => {
            return Err(ApiError(Error::PermissionDenied(
                "that shared page can't access this file".into(),
            )));
        }
        Principal::App { scopes, .. } => {
            if !app_blob_ceiling(scopes).allows_write_referenced() {
                return Err(ApiError(Error::PermissionDenied(format!(
                    "{} can't access files for that action",
                    who.path()
                ))));
            }
        }
        Principal::Person { .. } => {}
    }
    let blob = hub.store.blob(id)?;
    if !hub.store.authorize_blob(who, &blob, Access::Read)? {
        return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
    }
    if !hub.store.authorize_blob(who, &blob, Access::Write)? {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't delete blobs/{id}",
            who.path()
        ))));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct DownloadQuery {
    /// For `<img src>` on app pages, which can't send headers. Only share
    /// and page tokens work here, and only for downloads.
    access_token: Option<String>,
    /// Optional derived media variant: `thumb`, `view`, `poster`, or `original`.
    variant: Option<String>,
    /// Optional derived output format: `jpeg`, `webp`, or `png`.
    format: Option<String>,
}

enum ByteRange {
    /// Satisfiable inclusive `(start, end)` byte range.
    Slice(u64, u64),
    /// Invalid or out-of-bounds range → `416 Range Not Satisfiable`.
    Unsatisfiable,
    /// Multi-range or unsupported unit → ignore Range header and serve `200 OK`.
    Ignore,
}

fn parse_range_header(raw: &str, total: u64) -> ByteRange {
    let Some(spec) = raw.trim().strip_prefix("bytes=") else {
        return ByteRange::Ignore;
    };
    let spec = spec.trim();
    // Multi-range requests fall back to full 200 OK per RFC 9110.
    if spec.contains(',') {
        return ByteRange::Ignore;
    }
    let Some((start_s, end_s)) = spec.split_once('-') else {
        return ByteRange::Unsatisfiable;
    };
    if total == 0 {
        return ByteRange::Unsatisfiable;
    }
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        // Suffix range: bytes=-N
        let Ok(suffix) = end_s.parse::<u64>() else {
            return ByteRange::Unsatisfiable;
        };
        if suffix == 0 {
            return ByteRange::Unsatisfiable;
        }
        let start = total.saturating_sub(suffix);
        return ByteRange::Slice(start, total - 1);
    }
    let Ok(start) = start_s.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if start >= total {
        return ByteRange::Unsatisfiable;
    }
    if end_s.is_empty() {
        return ByteRange::Slice(start, total - 1);
    }
    let Ok(end) = end_s.parse::<u64>() else {
        return ByteRange::Unsatisfiable;
    };
    if end < start {
        return ByteRange::Unsatisfiable;
    }
    ByteRange::Slice(start, end.min(total - 1))
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let Some(raw) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    fn clean(s: &str) -> &str {
        s.trim().strip_prefix("W/").unwrap_or(s.trim())
    }
    let target = clean(etag);
    raw.split(',').any(|part| {
        let p = part.trim();
        p == "*" || clean(p) == target
    })
}

fn set_header(h: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        h.insert(name, v);
    }
}

async fn serve_download(
    hub: AppState,
    who: Principal,
    id: &str,
    q: DownloadQuery,
    headers: HeaderMap,
    is_head: bool,
) -> ApiResult {
    let (blob, level) = authorize_read_download(&hub, &who, id)?;
    let requested_variant = q
        .variant
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Variant::parse)
        .transpose()?;
    let requested_format = q
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(OutputFormat::parse)
        .transpose()?;

    let is_image = media::is_image_content_type(&blob.content_type);
    let is_video = media::is_video_content_type(&blob.content_type);

    let mut downgraded_bare = false;
    let effective_variant = match level {
        BlobDownloadAccess::Denied => {
            return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
        }
        BlobDownloadAccess::ViewOnly => match requested_variant {
            Some(Variant::Original) => {
                return Err(ApiError(Error::PermissionDenied(
                    "you don't have permission to download the original file".into(),
                )));
            }
            None if is_image => {
                downgraded_bare = true;
                Variant::View
            }
            None => {
                downgraded_bare = true;
                Variant::Original
            }
            Some(v) => v,
        },
        BlobDownloadAccess::Original => requested_variant.unwrap_or(Variant::Original),
    };

    if effective_variant == Variant::Original && requested_format.is_some() {
        return Err(ApiError(Error::invalid(
            "format can only be used with a derived variant such as variant=thumb or variant=view",
        )));
    }

    let resolved = if effective_variant == Variant::Original {
        hub.store
            .resolve_blob_variant(&blob, Variant::Original, None)?
    } else {
        let _permit = hub
            .media_semaphore
            .acquire()
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        let h = hub.clone();
        let b = blob.clone();
        tokio::task::spawn_blocking(move || {
            h.store
                .resolve_blob_variant(&b, effective_variant, requested_format)
        })
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??
    };

    let variant_header_value = if level == BlobDownloadAccess::ViewOnly
        && effective_variant == Variant::Original
        && is_video
    {
        "stream"
    } else {
        resolved.variant.as_str()
    };

    let cache_control = if downgraded_bare {
        // Bare `:download` can change between `view` and `original` when
        // capabilities change, so require ETag revalidation rather than immutable caching.
        "private, no-cache"
    } else {
        "private, max-age=31536000, immutable"
    };

    let inline = INLINE.contains(&resolved.content_type.as_str());
    let content_type = if inline {
        resolved.content_type.as_str()
    } else {
        "application/octet-stream"
    };

    if if_none_match_matches(&headers, &resolved.etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        let h = res.headers_mut();
        set_header(h, header::ETAG, &resolved.etag);
        set_header(h, header::CACHE_CONTROL, cache_control);
        set_header(h, header::ACCEPT_RANGES, "bytes");
        set_header(
            h,
            header::HeaderName::from_static("x-homestead-variant"),
            variant_header_value,
        );
        return Ok(res);
    }

    let total = resolved.size_bytes;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|raw| parse_range_header(raw, total));

    let (status, start, len, content_range) = match range {
        Some(ByteRange::Unsatisfiable) => {
            let mut res = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            let h = res.headers_mut();
            set_header(h, header::CONTENT_RANGE, &format!("bytes */{total}"));
            set_header(h, header::ACCEPT_RANGES, "bytes");
            return Ok(res);
        }
        Some(ByteRange::Slice(s, e)) => {
            let slice_len = e - s + 1;
            (
                StatusCode::PARTIAL_CONTENT,
                s,
                slice_len,
                Some(format!("bytes {s}-{e}/{total}")),
            )
        }
        None | Some(ByteRange::Ignore) => (StatusCode::OK, 0, total, None),
    };

    let body = if is_head {
        Body::empty()
    } else {
        let mut file = tokio::fs::File::open(&resolved.path)
            .await
            .map_err(|e| ApiError(Error::Internal(format!("open blob: {e}"))))?;
        if start > 0 {
            file.seek(SeekFrom::Start(start))
                .await
                .map_err(|e| ApiError(Error::Internal(format!("seek blob: {e}"))))?;
        }
        if status == StatusCode::PARTIAL_CONTENT {
            Body::from_stream(ReaderStream::new(file.take(len)))
        } else {
            Body::from_stream(ReaderStream::new(file))
        }
    };

    let mut res = Response::builder()
        .status(status)
        .body(body)
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    let h = res.headers_mut();
    set_header(h, header::CONTENT_TYPE, content_type);
    set_header(h, header::CONTENT_LENGTH, &len.to_string());
    set_header(h, header::ACCEPT_RANGES, "bytes");
    if let Some(cr) = content_range {
        set_header(h, header::CONTENT_RANGE, &cr);
    }
    set_header(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set_header(
        h,
        header::CONTENT_SECURITY_POLICY,
        "sandbox; default-src 'none'",
    );
    set_header(h, header::CACHE_CONTROL, cache_control);
    set_header(h, header::ETAG, &resolved.etag);
    set_header(
        h,
        header::HeaderName::from_static("x-homestead-variant"),
        variant_header_value,
    );
    set_header(
        h,
        header::CONTENT_DISPOSITION,
        if inline { "inline" } else { "attachment" },
    );
    Ok(res)
}

fn authenticate_download(
    hub: &Hub,
    q: &DownloadQuery,
    id_method: &str,
    headers: &HeaderMap,
) -> Result<Principal, ApiError> {
    match (&q.access_token, id_method.ends_with(":download")) {
        (Some(t), true) if t.starts_with("hsv_") || t.starts_with("hsp_") => {
            Ok(hub.store.authenticate(t)?)
        }
        _ => crate::auth::require_read(hub, headers),
    }
}

/// `GET /v1/blobs/{id}` for metadata, `GET /v1/blobs/{id}:download` for streamed bytes/variants.
pub async fn get(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    Query(q): Query<DownloadQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let who = authenticate_download(&hub, &q, &id_method, &headers)?;
    match id_method.split_once(':') {
        None => {
            let (blob, _) = authorize_read_download(&hub, &who, &id_method)?;
            ok_json(blob)
        }
        Some((id, "download")) => serve_download(hub, who, id, q, headers, false).await,
        Some((id, "inspect")) => {
            authorize_read_download(&hub, &who, id)?;
            let derived = crate::preprocess::inspect_blob(&hub.store, &format!("blobs/{id}"), false)?;
            ok_json(derived)
        }
        Some((_, other)) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

/// `HEAD /v1/blobs/{id}:download` for media players probing `Content-Length` and `Accept-Ranges`.
pub async fn head(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    Query(q): Query<DownloadQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let who = authenticate_download(&hub, &q, &id_method, &headers)?;
    match id_method.split_once(':') {
        Some((id, "download")) => serve_download(hub, who, id, q, headers, true).await,
        _ => Err(ApiError(Error::NotFound(
            "HEAD is only supported on /v1/blobs/{id}:download".into(),
        ))),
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
            authorize_read_download(&hub, &who, id)?;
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
        authorize_read_download(&hub, &who, id)?;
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
    authorize_read_download(&hub, &who, id)?;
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
            let (_, level) = authorize_read_download(&hub, &who, id)?;
            if level != BlobDownloadAccess::Original {
                return Err(ApiError(Error::PermissionDenied(
                    "you don't have permission to export the original file".into(),
                )));
            }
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
    authorize_delete(&hub, &who, &id)?;
    hub.store.delete_blob(&id)?;
    ok_json(json!({}))
}

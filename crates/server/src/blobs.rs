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
use homestead_core::access::app_allows_blob;
use homestead_core::blob::MAX_BLOB_BYTES;
use homestead_core::{Access, Error, Principal};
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
    if let Principal::App { scopes, .. } = &who {
        if !app_allows_blob(scopes, Access::Read) {
            return Err(ApiError(Error::PermissionDenied(format!(
                "{} can't list files",
                who.path()
            ))));
        }
    }
    let blobs = hub
        .store
        .visible_blobs(&who, q.max_page_size.unwrap_or(100))?;
    ok_json(json!({"results": blobs}))
}

pub(crate) fn visible_blob(hub: &Hub, who: &Principal, id: &str) -> Option<homestead_core::Blob> {
    authorize_read_blob(hub, who, id).ok()
}

fn authorize_read_blob(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> Result<homestead_core::Blob, ApiError> {
    if hub.extensions.blob_allows_read(hub, who, &format!("blobs/{id}")) {
        return Ok(hub.store.blob(id)?);
    }
    if let Principal::App { scopes, .. } = who {
        if !app_allows_blob(scopes, Access::Read) {
            return Err(ApiError(Error::PermissionDenied(format!(
                "{} can't access files for that action",
                who.path()
            ))));
        }
    }
    let blob = hub.store.blob(id)?;
    if !hub.store.authorize_blob(who, &blob, Access::Read)? {
        return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
    }
    Ok(blob)
}

fn authorize_inspect(
    hub: &Hub,
    who: &Principal,
    id: &str,
) -> Result<homestead_core::Blob, ApiError> {
    authorize_read_blob(hub, who, id)
}

fn authorize_delete(hub: &Hub, who: &Principal, id: &str) -> Result<(), ApiError> {
    if let Principal::App { scopes, .. } = who {
        if !app_allows_blob(scopes, Access::Write) {
            return Err(ApiError(Error::PermissionDenied(format!(
                "{} can't access files for that action",
                who.path()
            ))));
        }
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

fn body_from_blocking_reader(reader: Box<dyn std::io::Read + Send>, max_len: u64) -> Body {
    let (tx, rx) =
        tokio::sync::mpsc::channel::<std::result::Result<axum::body::Bytes, std::io::Error>>(4);
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut limited = reader.take(max_len);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match limited.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .blocking_send(Ok(axum::body::Bytes::copy_from_slice(&buf[..n])))
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) => {
                    let _ = tx.blocking_send(Err(e));
                    break;
                }
            }
        }
    });
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Body::from_stream(stream)
}

async fn serve_download(
    hub: AppState,
    who: Principal,
    id: &str,
    _q: DownloadQuery,
    headers: HeaderMap,
    is_head: bool,
) -> ApiResult {
    let blob = authorize_read_blob(&hub, &who, id)?;
    let etag = format!("\"{}\"", blob.sha256);
    let cache_control = "private, max-age=31536000, immutable";
    let inline = INLINE.contains(&blob.content_type.as_str());
    let content_type = if inline {
        blob.content_type.as_str()
    } else {
        "application/octet-stream"
    };

    if if_none_match_matches(&headers, &etag) {
        let mut res = StatusCode::NOT_MODIFIED.into_response();
        let h = res.headers_mut();
        set_header(h, header::ETAG, &etag);
        set_header(h, header::CACHE_CONTROL, cache_control);
        set_header(h, header::ACCEPT_RANGES, "bytes");
        return Ok(res);
    }

    let total = blob.size_bytes.max(0) as u64;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|raw| parse_range_header(raw, total));

    let (status, start, end, len, content_range) = match range {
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
                e,
                slice_len,
                Some(format!("bytes {s}-{e}/{total}")),
            )
        }
        None | Some(ByteRange::Ignore) => (
            StatusCode::OK,
            0,
            total.saturating_sub(1),
            total,
            None,
        ),
    };

    let body = if is_head {
        let h = hub.clone();
        let sha = blob.sha256.clone();
        let blob_id = id.to_string();
        let exists = tokio::task::spawn_blocking(move || h.store.blob_backend().exists(&sha))
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
        if !exists {
            return Err(ApiError(Error::Internal(format!(
                "file for blobs/{blob_id} is missing"
            ))));
        }
        Body::empty()
    } else {
        let h = hub.clone();
        let sha = blob.sha256.clone();
        let range_opt = (status == StatusCode::PARTIAL_CONTENT).then_some((start, end));
        let stream = tokio::task::spawn_blocking(move || h.store.open_blob_stream(&sha, range_opt))
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
        match stream {
            homestead_core::BlobReadStream::LocalFile(file_path) => {
                let mut file = tokio::fs::File::open(&file_path)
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
            }
            homestead_core::BlobReadStream::Reader(reader) => {
                body_from_blocking_reader(reader, len)
            }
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
    set_header(h, header::ETAG, &etag);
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
            let blob = authorize_read_blob(&hub, &who, &id_method)?;
            ok_json(blob)
        }
        Some((id, "download")) => serve_download(hub, who, id, q, headers, false).await,
        Some((id, "inspect")) => {
            authorize_inspect(&hub, &who, id)?;
            let h = hub.clone();
            let blob_path = format!("blobs/{id}");
            let derived = tokio::task::spawn_blocking(move || {
                crate::preprocess::inspect_blob(&h.store, &blob_path, false)
            })
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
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
            authorize_delete(&hub, &who, id)?;
            let h = hub.clone();
            let blob_path = format!("blobs/{id}");
            let derived = tokio::task::spawn_blocking(move || {
                crate::preprocess::inspect_blob(&h.store, &blob_path, true)
            })
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(derived)
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

pub async fn delete(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let blob = hub.store.blob(&id)?;
    if !hub.store.authorize_blob(&who, &blob, Access::Read)? {
        return Err(ApiError(Error::NotFound(format!("blobs/{id} not found"))));
    }
    let decision = hub
        .store
        .evaluate_blob_policy(&who, Some(&blob), Some(&blob.owner), Access::Write);
    match decision {
        homestead_core::Decision::Allow => {
            let h = hub.clone();
            tokio::task::spawn_blocking(move || h.store.delete_blob(&id))
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(json!({}))
        }
        homestead_core::Decision::RequireProposal { reason } => {
            let actor = hub.store.actor_context(&who)?;
            let (_, op) = hub.store.create_proposal(
                &who,
                &actor,
                homestead_core::CreateProposalInput {
                    title: String::new(),
                    reason: String::new(),
                    policy_reason: reason,
                    derived_from: Vec::new(),
                    changes: vec![homestead_core::ProposalChange::BlobDelete {
                        path: blob.path,
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )?;
            Ok(crate::proposals::accepted_operation(&op))
        }
        homestead_core::Decision::Deny { reason } => Err(ApiError(Error::PermissionDenied(reason))),
    }
}

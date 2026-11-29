//! Managed local media disk cache, permission-aware revoke/downgrade pruning,
//! and durable offline media upload queue.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use rand::Rng;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cache::{next_ts_ms, MediaCacheRow, UploadQueueRow};
use crate::http::ConditionalDownload;
use crate::{
    build_blob_download_path, invalid, parse_access_policy, parse_blob_info, readable_collections,
    sync, validate_blob_path, validate_content_type, BlobInfo, CachedBlob, CompletedUpload,
    Homestead, HomesteadError, MediaCacheStats, MediaPruneReport, QueuedUpload, Record, Result,
    SyncReport, TransferProgress, UploadQueueReport,
};

pub(crate) const PENDING_BLOB_PREFIX: &str = "pending://";

const RESERVED_RECORD_FIELDS: &[&str] = &[
    "id",
    "path",
    "etag",
    "create_time",
    "update_time",
    "owner",
    "created_by",
];

fn new_upload_id() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let rest: String = (0..15)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect();
    format!("up{rest}")
}

pub(crate) fn normalize_variant_and_format(variant: &str, format: &str) -> Result<(String, String)> {
    let v = variant.trim();
    let nv = if v.is_empty() {
        String::new()
    } else {
        match v.to_ascii_lowercase().as_str() {
            "thumb" => "thumb".to_string(),
            "view" => "view".to_string(),
            "poster" => "poster".to_string(),
            "original" => "original".to_string(),
            other => {
                return Err(invalid(format!(
                    "variant must be \"thumb\", \"view\", \"poster\", or \"original\" (got \"{other}\")"
                )));
            }
        }
    };
    let f = format.trim();
    let nf = if f.is_empty() {
        String::new()
    } else {
        match f.to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => "jpeg".to_string(),
            "webp" => "webp".to_string(),
            "png" => "png".to_string(),
            other => {
                return Err(invalid(format!(
                    "format must be \"jpeg\", \"webp\", or \"png\" (got \"{other}\")"
                )));
            }
        }
    };
    Ok((nv, nf))
}

pub(crate) fn ext_for_content_type(ct: &str) -> &'static str {
    let base = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/heic" => "heic",
        "image/heif" => "heif",
        "image/avif" => "avif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "application/pdf" => "pdf",
        "text/plain" => "txt",
        _ => "bin",
    }
}

fn cache_file_name(blob_path: &str, req_variant: &str, req_format: &str, content_type: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(blob_path.as_bytes());
    hasher.update(b"\0");
    hasher.update(req_variant.as_bytes());
    hasher.update(b"\0");
    hasher.update(req_format.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    let ext = ext_for_content_type(content_type);
    format!("{hex}.{ext}")
}

fn cached_blob_from_row(h: &Homestead, row: &MediaCacheRow, from_cache: bool) -> CachedBlob {
    CachedBlob {
        blob_path: row.blob_path.clone(),
        file_path: h
            .cache
            .media_path(&row.file_name)
            .to_string_lossy()
            .into_owned(),
        content_type: row.content_type.clone(),
        variant: row.served_variant.clone(),
        size_bytes: row.size_bytes,
        etag: row.etag.clone(),
        from_cache,
    }
}

fn resolve_pending_blob(h: &Homestead, upload_id: &str) -> Result<Option<CachedBlob>> {
    let Some(row) = h.cache.get_upload(upload_id)? else {
        return Ok(None);
    };
    let path = h.cache.upload_path(&row.staged_file);
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(CachedBlob {
        blob_path: format!("{PENDING_BLOB_PREFIX}{}", row.id),
        file_path: path.to_string_lossy().into_owned(),
        content_type: row.content_type,
        variant: "original".into(),
        size_bytes: row.size_bytes,
        etag: String::new(),
        from_cache: true,
    }))
}

/// Purely local lookup in the managed media cache (also resolves `pending://{upload_id}`).
pub(crate) fn cached_blob(
    h: &Homestead,
    path: &str,
    variant: &str,
    format: &str,
) -> Result<Option<CachedBlob>> {
    let trimmed = path.trim();
    if let Some(upload_id) = trimmed.strip_prefix(PENDING_BLOB_PREFIX) {
        if upload_id.is_empty() {
            return Err(invalid("invalid pending upload path"));
        }
        return resolve_pending_blob(h, upload_id);
    }
    let bp = validate_blob_path(trimmed)?;
    let (nv, nf) = normalize_variant_and_format(variant, format)?;
    let Some(row) = h.cache.get_media(&bp, &nv, &nf)? else {
        return Ok(None);
    };
    let disk_path = h.cache.media_path(&row.file_name);
    if !disk_path.is_file() {
        let _ = h.cache.delete_media_key(&bp, &nv, &nf);
        return Ok(None);
    }
    let _ = h.cache.touch_media(&bp, &nv, &nf);
    Ok(Some(cached_blob_from_row(h, &row, true)))
}

/// Fetches a blob (or derived variant) into the managed media cache.
///
/// - When `revalidate == false`: serves immediately from disk on cache hit.
/// - When `revalidate == true`: sends `If-None-Match` if cached, returning the
///   cached file on `304 Not Modified`, replacing it on `200 OK`, and purging
///   it immediately on `403`/`404`.
pub(crate) fn fetch_cached_blob(
    h: &Homestead,
    path: &str,
    variant: &str,
    format: &str,
    revalidate: bool,
    progress: Option<&dyn TransferProgress>,
) -> Result<CachedBlob> {
    let trimmed = path.trim();
    if let Some(upload_id) = trimmed.strip_prefix(PENDING_BLOB_PREFIX) {
        if upload_id.is_empty() {
            return Err(invalid("invalid pending upload path"));
        }
        return resolve_pending_blob(h, upload_id)?
            .ok_or_else(|| invalid(format!("queued upload \"{upload_id}\" not found")));
    }

    let bp = validate_blob_path(trimmed)?;
    let (nv, nf) = normalize_variant_and_format(variant, format)?;
    let url_path = build_blob_download_path(&bp, &nv, &nf)?;

    let existing = match h.cache.get_media(&bp, &nv, &nf)? {
        Some(row) if h.cache.media_path(&row.file_name).is_file() => Some(row),
        Some(_) => {
            let _ = h.cache.delete_media_key(&bp, &nv, &nf);
            None
        }
        None => None,
    };

    if !revalidate {
        if let Some(row) = existing {
            let _ = h.cache.touch_media(&bp, &nv, &nf);
            return Ok(cached_blob_from_row(h, &row, true));
        }
    }

    let if_none_match = existing
        .as_ref()
        .map(|r| r.etag.as_str())
        .filter(|e| !e.is_empty());

    let media_dir = h.cache.media_dir();
    std::fs::create_dir_all(&media_dir).map_err(|e| {
        invalid(format!(
            "can't create media cache dir {}: {e}",
            media_dir.display()
        ))
    })?;
    let stage_path = media_dir.join(format!(".homestead-stage-{:016x}.tmp", rand::random::<u64>()));
    let had_session = h.http.session().is_some();

    let outcome = h
        .http
        .download_to_file_conditional(&url_path, &stage_path, if_none_match, progress);

    match outcome {
        Ok(ConditionalDownload::NotModified) => {
            let _ = std::fs::remove_file(&stage_path);
            let Some(row) = existing else {
                return Err(invalid("received 304 Not Modified without a cached file"));
            };
            let _ = h.cache.touch_media(&bp, &nv, &nf);
            Ok(cached_blob_from_row(h, &row, true))
        }
        Ok(ConditionalDownload::Downloaded(meta)) => {
            let final_name = cache_file_name(&bp, &nv, &nf, &meta.content_type);
            let final_path = h.cache.media_path(&final_name);
            if let Err(e) = std::fs::rename(&stage_path, &final_path) {
                let _ = std::fs::remove_file(&stage_path);
                return Err(invalid(format!(
                    "can't save cached media {}: {e}",
                    final_path.display()
                )));
            }
            let ts = next_ts_ms();
            let row = MediaCacheRow {
                blob_path: bp.clone(),
                req_variant: nv.clone(),
                req_format: nf.clone(),
                served_variant: meta.variant,
                content_type: meta.content_type,
                etag: meta.etag,
                size_bytes: meta.size_bytes,
                file_name: final_name,
                last_used_ms: ts,
                created_ms: ts,
            };
            if let Some(old_file) = h.cache.put_media(&row)? {
                let _ = std::fs::remove_file(h.cache.media_path(&old_file));
            }
            let _ = h.cache.evict_media_lru(Some((&bp, &nv, &nf)));
            Ok(cached_blob_from_row(h, &row, false))
        }
        Err(HomesteadError::Refused { status: 403, detail }) => {
            let _ = std::fs::remove_file(&stage_path);
            if nv == "original" {
                let _ = evict_original_variants_for_blob(h, &bp);
            } else {
                let _ = h.cache.delete_media_for_blob(&bp);
            }
            Err(HomesteadError::Refused {
                status: 403,
                detail,
            })
        }
        Err(HomesteadError::Refused { status: 404, detail }) => {
            let _ = std::fs::remove_file(&stage_path);
            let _ = h.cache.delete_media_for_blob(&bp);
            Err(HomesteadError::Refused {
                status: 404,
                detail,
            })
        }
        Err(HomesteadError::SignedOut { detail }) => {
            let _ = std::fs::remove_file(&stage_path);
            if had_session {
                let _ = h.cache.clear_all();
            }
            Err(HomesteadError::SignedOut { detail })
        }
        Err(e) => {
            let _ = std::fs::remove_file(&stage_path);
            Err(e)
        }
    }
}

fn evict_original_variants_for_blob(h: &Homestead, blob_path: &str) -> Result<(u32, u64)> {
    let rows = h.cache.list_all_media()?;
    let mut removed = 0u32;
    let mut freed = 0u64;
    for row in rows {
        if row.blob_path == blob_path
            && (row.served_variant == "original" || row.req_variant == "original")
        {
            if let Some(del) =
                h.cache
                    .delete_media_key(&row.blob_path, &row.req_variant, &row.req_format)?
            {
                removed += 1;
                freed = freed.saturating_add(del.size_bytes);
            }
        }
    }
    Ok((removed, freed))
}

pub(crate) fn evict_cached_blob(h: &Homestead, path: &str) -> Result<u32> {
    let bp = validate_blob_path(path)?;
    let removed = h.cache.delete_media_for_blob(&bp)?;
    Ok(removed.len() as u32)
}

pub(crate) fn clear_media_cache(h: &Homestead) -> Result<MediaCacheStats> {
    h.cache.clear_media_cache()?;
    h.cache.media_cache_stats()
}

pub(crate) fn set_media_cache_max_bytes(h: &Homestead, max_bytes: u64) -> Result<MediaCacheStats> {
    h.cache.set_media_cache_max_bytes(max_bytes)?;
    let _ = h.cache.evict_media_lru(None)?;
    h.cache.media_cache_stats()
}

// ---------------------------------------------------------------------------
// Reference extraction & permission-aware media pruning
// ---------------------------------------------------------------------------

fn looks_like_record_ref(s: &str) -> bool {
    let Some((coll, id)) = s.split_once('/') else {
        return false;
    };
    if coll.is_empty() || id.is_empty() || id.contains('/') || coll == "blobs" {
        return false;
    }
    let valid_part = |p: &str| {
        p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    valid_part(coll) && valid_part(id)
}

fn walk_refs(val: &Value, blobs: &mut HashSet<String>, rec_refs: &mut Vec<String>) {
    match val {
        Value::String(s) => {
            if s.starts_with("blobs/") {
                if let Ok(bp) = validate_blob_path(s) {
                    blobs.insert(bp);
                }
            } else if looks_like_record_ref(s) {
                rec_refs.push(s.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                walk_refs(item, blobs, rec_refs);
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if RESERVED_RECORD_FIELDS.contains(&k.as_str()) {
                    continue;
                }
                walk_refs(v, blobs, rec_refs);
            }
        }
        _ => {}
    }
}

pub(crate) fn extract_blob_paths_from_record_json(json_str: &str) -> HashSet<String> {
    let mut blobs = HashSet::new();
    let mut rec_refs = Vec::new();
    if let Ok(val) = serde_json::from_str::<Value>(json_str) {
        walk_refs(&val, &mut blobs, &mut rec_refs);
    }
    blobs
}

struct CachedRecInfo {
    collection: String,
    path: String,
    created_by: Option<String>,
    rec_refs: Vec<String>,
}

fn collect_ancestors(
    start: &CachedRecInfo,
    by_path: &HashMap<String, CachedRecInfo>,
) -> HashSet<String> {
    let mut ancestors = HashSet::new();
    let mut queue = VecDeque::new();
    ancestors.insert(start.path.clone());
    queue.push_back((start.path.clone(), 0usize));

    while let Some((cur, depth)) = queue.pop_front() {
        if depth >= 8 {
            continue;
        }
        let Some(info) = by_path.get(&cur) else {
            continue;
        };
        for target in &info.rec_refs {
            if ancestors.insert(target.clone()) {
                queue.push_back((target.clone(), depth + 1));
            }
        }
    }
    ancestors
}

fn configured_original_capability(h: &Homestead, perms: &Value) -> Option<String> {
    if let Some(cap) = perms["original_capability"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(cap.to_string());
    }
    parse_access_policy(&h.config.access_policy_json)
        .ok()
        .flatten()
        .and_then(|pol| {
            pol["blob_policy"]["original_capability"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

fn original_allowed_for_blob(
    blob_path: &str,
    perms: &Value,
    cap_id: &str,
    by_path: &HashMap<String, CachedRecInfo>,
    blob_to_records: &HashMap<String, Vec<String>>,
) -> bool {
    if perms["person"]["role"].as_str() == Some("admin") {
        return true;
    }
    let person_path = perms["person"]["path"].as_str().unwrap_or("");
    let targets = perms["targets"].as_object();

    if let Some(rec_paths) = blob_to_records.get(blob_path) {
        if !rec_paths.is_empty() {
            for rp in rec_paths {
                let Some(info) = by_path.get(rp) else {
                    continue;
                };
                if !person_path.is_empty() && info.created_by.as_deref() == Some(person_path) {
                    return true;
                }
                let ancestors = collect_ancestors(info, by_path);
                let mut matched_any_target = false;
                if let Some(target_map) = targets {
                    for anc in &ancestors {
                        if let Some(tval) = target_map.get(anc) {
                            matched_any_target = true;
                            if tval["capabilities"][cap_id].as_bool() == Some(true) {
                                return true;
                            }
                        }
                    }
                }
                if !matched_any_target {
                    if let Some(allowed) =
                        perms["collections"][&info.collection]["original_blobs_allowed"].as_bool()
                    {
                        if allowed {
                            return true;
                        }
                    } else if perms["app_capabilities"][cap_id].as_bool() == Some(true) {
                        return true;
                    }
                }
            }
            return false;
        }
    }

    perms["app_capabilities"][cap_id].as_bool().unwrap_or(false)
}

/// Prunes cached media files that:
/// 1. Are no longer permitted because blob access is `"none"` or because the
///    blob is no longer referenced by any visible cached record (for
///    `*_referenced` modes or records explicitly removed).
/// 2. Are cached `"original"` variants after the caller lost `original_capability`.
/// 3. Are untracked orphan files on disk or exceed the configured LRU cap.
pub(crate) fn prune_media_cache(
    h: &Homestead,
    explicitly_removed_blobs: &HashSet<String>,
    check_unreferenced: bool,
) -> Result<MediaPruneReport> {
    let mut report = MediaPruneReport::default();

    let perms: Option<Value> = h
        .cache
        .meta("permissions_json")?
        .and_then(|raw| serde_json::from_str(&raw).ok());

    let cached_rows = h.cache.list_all_media()?;
    if cached_rows.is_empty() {
        report.bytes_freed = report
            .bytes_freed
            .saturating_add(h.cache.remove_orphan_media_files()?);
        return Ok(report);
    }

    // 1. Complete blob access revocation (`blobs == "none"`).
    if perms
        .as_ref()
        .and_then(|p| p["blobs"].as_str())
        == Some("none")
    {
        for row in cached_rows {
            if let Some(del) =
                h.cache
                    .delete_media_key(&row.blob_path, &row.req_variant, &row.req_format)?
            {
                report.removed_unreferenced += 1;
                report.bytes_freed = report.bytes_freed.saturating_add(del.size_bytes);
            }
        }
        report.bytes_freed = report
            .bytes_freed
            .saturating_add(h.cache.remove_orphan_media_files()?);
        return Ok(report);
    }

    // Build index of visible cached records and referenced blobs.
    let all_records = h.cache.all_records()?;
    let mut referenced_blobs: HashSet<String> = HashSet::new();
    let mut by_path: HashMap<String, CachedRecInfo> = HashMap::new();
    let mut blob_to_records: HashMap<String, Vec<String>> = HashMap::new();

    for rec in all_records {
        let Ok(val) = serde_json::from_str::<Value>(&rec.json) else {
            continue;
        };
        let mut blobs = HashSet::new();
        let mut rec_refs = Vec::new();
        walk_refs(&val, &mut blobs, &mut rec_refs);
        for bp in &blobs {
            referenced_blobs.insert(bp.clone());
            blob_to_records
                .entry(bp.clone())
                .or_default()
                .push(rec.path.clone());
        }
        let created_by = val["created_by"].as_str().map(str::to_string);
        by_path.insert(
            rec.path.clone(),
            CachedRecInfo {
                collection: rec.collection,
                path: rec.path,
                created_by,
                rec_refs,
            },
        );
    }
    for bp in h.cache.upload_referenced_blobs()? {
        referenced_blobs.insert(bp);
    }

    let has_synced_collections =
        h.cache.meta("cursor")?.is_some() && !readable_collections(&h.config.scopes).is_empty();
    let restricted_blobs = matches!(
        perms.as_ref().and_then(|p| p["blobs"].as_str()),
        Some("read_referenced" | "write_referenced")
    );

    // 2. Evict unreferenced / revoked blobs.
    let mut remaining_rows = Vec::with_capacity(cached_rows.len());
    for row in cached_rows {
        let drop_unreferenced = (check_unreferenced && restricted_blobs && has_synced_collections)
            && !referenced_blobs.contains(&row.blob_path);
        let drop_explicit = explicitly_removed_blobs.contains(&row.blob_path)
            && !referenced_blobs.contains(&row.blob_path);
        if drop_unreferenced || drop_explicit {
            if let Some(del) =
                h.cache
                    .delete_media_key(&row.blob_path, &row.req_variant, &row.req_format)?
            {
                report.removed_unreferenced += 1;
                report.bytes_freed = report.bytes_freed.saturating_add(del.size_bytes);
            }
        } else {
            remaining_rows.push(row);
        }
    }

    // 3. Evict cached `"original"` entries if `original_capability` was revoked.
    if let Some(ref p) = perms {
        if let Some(cap_id) = configured_original_capability(h, p) {
            for row in remaining_rows {
                if (row.served_variant == "original" || row.req_variant == "original")
                    && !original_allowed_for_blob(
                        &row.blob_path,
                        p,
                        &cap_id,
                        &by_path,
                        &blob_to_records,
                    )
                {
                    if let Some(del) = h.cache.delete_media_key(
                        &row.blob_path,
                        &row.req_variant,
                        &row.req_format,
                    )? {
                        report.removed_downgraded += 1;
                        report.bytes_freed = report.bytes_freed.saturating_add(del.size_bytes);
                    }
                }
            }
        }
    }

    // 4. Clean up orphan files and enforce LRU cap.
    report.bytes_freed = report
        .bytes_freed
        .saturating_add(h.cache.remove_orphan_media_files()?);
    let (lru_count, lru_bytes) = h.cache.evict_media_lru(None)?;
    report.removed_lru += lru_count;
    report.bytes_freed = report.bytes_freed.saturating_add(lru_bytes);

    Ok(report)
}

// ---------------------------------------------------------------------------
// Durable offline upload queue
// ---------------------------------------------------------------------------

fn copy_file_atomically(src: &Path, dest: &Path) -> Result<u64> {
    use std::io::{Read, Write};

    let meta = std::fs::metadata(src)
        .map_err(|e| invalid(format!("can't read {}: {e}", src.display())))?;
    if !meta.is_file() {
        return Err(invalid(format!("{} is not a file", src.display())));
    }
    if meta.len() == 0 {
        return Err(invalid("the upload is empty"));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| invalid(format!("can't create {}: {e}", parent.display())))?;
    }
    let tmp = dest
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!(".stage-{:016x}.tmp", rand::random::<u64>()));

    let mut reader = std::fs::File::open(src)
        .map_err(|e| invalid(format!("can't open {}: {e}", src.display())))?;
    let mut writer = std::fs::File::create(&tmp)
        .map_err(|e| invalid(format!("can't stage upload {}: {e}", dest.display())))?;
    let mut buf = [0u8; 64 * 1024];
    let mut copied: u64 = 0;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(writer);
                let _ = std::fs::remove_file(&tmp);
                return Err(invalid(format!("can't read {}: {e}", src.display())));
            }
        };
        if let Err(e) = writer.write_all(&buf[..n]) {
            drop(writer);
            let _ = std::fs::remove_file(&tmp);
            return Err(invalid(format!(
                "can't write staged upload {}: {e}",
                dest.display()
            )));
        }
        copied = copied.saturating_add(n as u64);
    }
    if let Err(e) = writer.sync_all() {
        drop(writer);
        let _ = std::fs::remove_file(&tmp);
        return Err(invalid(format!("can't sync staged upload: {e}")));
    }
    drop(writer);
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(invalid(format!("can't finalize staged upload: {e}")));
    }
    Ok(copied)
}

fn put_optimistic_record(
    h: &Homestead,
    collection: &str,
    record_id: &str,
    field: &str,
    clean_json: &str,
    upload_id: &str,
) -> Result<()> {
    let mut body: serde_json::Map<String, Value> =
        serde_json::from_str(clean_json).map_err(|e| invalid(e.to_string()))?;
    body.insert("path".into(), format!("{collection}/{record_id}").into());
    body.insert("id".into(), record_id.into());
    body.insert(field.into(), format!("{PENDING_BLOB_PREFIX}{upload_id}").into());
    h.cache.put(&Value::Object(body))?;
    Ok(())
}

fn remove_unsynced_optimistic_record(h: &Homestead, row: &UploadQueueRow) {
    if let (Some(coll), Some(rid)) = (&row.record_collection, &row.record_id) {
        if let Ok(Some(rec)) = h.cache.get(coll, rid) {
            if rec.etag.is_empty() {
                let _ = h.cache.remove(coll, rid);
            }
        }
    }
}

/// Stages a durable local copy of `file_path` and queues it for background or
/// manual upload, optionally coupled with atomic creation of a record whose
/// `record_field` receives the uploaded `"blobs/{id}"` path.
pub(crate) fn queue_blob_upload(
    h: &Homestead,
    file_path: &str,
    content_type: &str,
    record_collection: Option<&str>,
    record_field: Option<&str>,
    record_json: Option<&str>,
) -> Result<QueuedUpload> {
    let fp = file_path.trim();
    if fp.is_empty() {
        return Err(invalid("file_path is required"));
    }
    let ct = validate_content_type(content_type)?;

    let coll_opt = record_collection
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let field_opt = record_field
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let raw_json_opt = record_json.map(str::trim).filter(|s| !s.is_empty());

    let (record_collection, record_id, record_field, clean_record_json) =
        if let Some(coll) = coll_opt {
            if coll.contains('/') || coll.contains(char::is_whitespace) {
                return Err(invalid(format!("invalid collection \"{coll}\"")));
            }
            let Some(field) = field_opt else {
                return Err(invalid(
                    "record_field is required when record_collection is provided",
                ));
            };
            if RESERVED_RECORD_FIELDS.contains(&field.as_str())
                || field.contains(char::is_whitespace)
            {
                return Err(invalid(format!("invalid record_field \"{field}\"")));
            }
            let mut map = match raw_json_opt {
                Some(raw) => match serde_json::from_str::<Value>(raw) {
                    Ok(Value::Object(m)) => m,
                    _ => return Err(invalid("record_json must be a JSON object")),
                },
                None => serde_json::Map::new(),
            };
            let rid = match map.remove("id") {
                Some(Value::String(id)) if !id.is_empty() => id,
                _ => sync::new_id(),
            };
            for k in RESERVED_RECORD_FIELDS {
                map.remove(*k);
            }
            map.remove(&field);
            (
                Some(coll),
                Some(rid),
                Some(field),
                Some(Value::Object(map).to_string()),
            )
        } else {
            if field_opt.is_some() || raw_json_opt.is_some() {
                return Err(invalid(
                    "record_collection is required when record_field or record_json is provided",
                ));
            }
            (None, None, None, None)
        };

    let upload_id = new_upload_id();
    let staged_file = format!("{upload_id}.{}", ext_for_content_type(ct));
    let dest = h.cache.upload_path(&staged_file);
    let size_bytes = copy_file_atomically(Path::new(fp), &dest)?;

    let ts = next_ts_ms();
    let row = UploadQueueRow {
        id: upload_id.clone(),
        staged_file,
        content_type: ct.to_string(),
        size_bytes,
        state: "pending".into(),
        uploaded_blob: None,
        record_collection: record_collection.clone(),
        record_id: record_id.clone(),
        record_field: record_field.clone(),
        record_json: clean_record_json.clone(),
        last_error: None,
        attempts: 0,
        created_ms: ts,
        updated_ms: ts,
    };

    if let Err(e) = h.cache.insert_upload(&row) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }

    if let (Some(coll), Some(rid), Some(field), Some(clean_json)) = (
        record_collection.as_deref(),
        record_id.as_deref(),
        record_field.as_deref(),
        clean_record_json.as_deref(),
    ) {
        if let Err(e) = put_optimistic_record(h, coll, rid, field, clean_json, &upload_id) {
            let _ = h.cache.delete_upload(&upload_id, true);
            return Err(e);
        }
    }

    Ok(h.cache.to_queued_upload(row))
}

fn is_permanent_client_status(status: u16) -> bool {
    (400..500).contains(&status) && !matches!(status, 401 | 408 | 429)
}

fn seed_media_cache_from_upload(h: &Homestead, staged_path: &Path, blob: &BlobInfo) {
    if !staged_path.is_file() {
        return;
    }
    let media_dir = h.cache.media_dir();
    if std::fs::create_dir_all(&media_dir).is_err() {
        return;
    }
    let final_name = cache_file_name(&blob.path, "original", "", &blob.content_type);
    let final_path = h.cache.media_path(&final_name);
    if std::fs::rename(staged_path, &final_path).is_err() {
        return;
    }
    let ts = next_ts_ms();
    let etag = if blob.sha256.is_empty() {
        String::new()
    } else {
        format!("\"{}\"", blob.sha256)
    };
    let row = MediaCacheRow {
        blob_path: blob.path.clone(),
        req_variant: "original".into(),
        req_format: String::new(),
        served_variant: "original".into(),
        content_type: blob.content_type.clone(),
        etag,
        size_bytes: blob.size,
        file_name: final_name,
        last_used_ms: ts,
        created_ms: ts,
    };
    if let Ok(Some(old_file)) = h.cache.put_media(&row) {
        let _ = std::fs::remove_file(h.cache.media_path(&old_file));
    }
    let _ = h
        .cache
        .evict_media_lru(Some((&blob.path, "original", "")));
}

/// Flushes runnable queued uploads in FIFO order. Caller must hold `h.sync_lock`.
pub(crate) fn flush_uploads_locked(
    h: &Homestead,
    mut sync_report: Option<&mut SyncReport>,
    progress: Option<&dyn TransferProgress>,
) -> Result<UploadQueueReport> {
    let mut report = UploadQueueReport::default();

    while let Some(row) = h.cache.next_runnable_upload()? {
        let staged_path = h.cache.upload_path(&row.staged_file);
        let had_session = h.http.session().is_some();

        // Phase 1: Stream blob upload (skipped if already persisted in `uploaded_blob`).
        let blob_info = if let Some(ref existing_blob_path) = row.uploaded_blob {
            let id = existing_blob_path
                .strip_prefix("blobs/")
                .unwrap_or(existing_blob_path)
                .to_string();
            BlobInfo {
                path: existing_blob_path.clone(),
                id,
                content_type: row.content_type.clone(),
                size: row.size_bytes,
                sha256: String::new(),
            }
        } else {
            if !staged_path.is_file() {
                let msg = format!("{}: staged upload file is missing", row.id);
                let _ = h
                    .cache
                    .mark_upload_state(&row.id, "failed", None, Some(&msg), false);
                remove_unsynced_optimistic_record(h, &row);
                report.failed.push(msg.clone());
                if let Some(sr) = sync_report.as_deref_mut() {
                    sr.refused.push(msg);
                }
                continue;
            }
            h.cache
                .mark_upload_state(&row.id, "uploading", None, None, true)?;
            match h
                .http
                .upload_file("v1/blobs", &row.content_type, &staged_path, progress)
            {
                Ok(v) => {
                    let info = parse_blob_info(&v, &row.content_type, row.size_bytes)?;
                    h.cache.mark_upload_state(
                        &row.id,
                        "uploaded",
                        Some(&info.path),
                        None,
                        false,
                    )?;
                    info
                }
                Err(HomesteadError::Refused { status: 403, detail }) => {
                    if let Some(w) = sync::waiting(h) {
                        let _ = h.cache.mark_upload_state(
                            &row.id,
                            "pending",
                            None,
                            Some(&w.to_string()),
                            false,
                        );
                        return Err(w);
                    }
                    let msg = format!("{}: {detail}", row.id);
                    let _ = h
                        .cache
                        .mark_upload_state(&row.id, "failed", None, Some(&detail), false);
                    remove_unsynced_optimistic_record(h, &row);
                    report.failed.push(msg.clone());
                    if let Some(sr) = sync_report.as_deref_mut() {
                        sr.refused.push(msg);
                        if let Some(ref c) = row.record_collection {
                            if !sr.changed.contains(c) {
                                sr.changed.push(c.clone());
                            }
                        }
                    }
                    continue;
                }
                Err(HomesteadError::Refused { status, detail })
                    if is_permanent_client_status(status) =>
                {
                    let msg = format!("{}: {detail}", row.id);
                    let _ = h
                        .cache
                        .mark_upload_state(&row.id, "failed", None, Some(&detail), false);
                    remove_unsynced_optimistic_record(h, &row);
                    report.failed.push(msg.clone());
                    if let Some(sr) = sync_report.as_deref_mut() {
                        sr.refused.push(msg);
                        if let Some(ref c) = row.record_collection {
                            if !sr.changed.contains(c) {
                                sr.changed.push(c.clone());
                            }
                        }
                    }
                    continue;
                }
                Err(HomesteadError::SignedOut { detail }) => {
                    let _ = h
                        .cache
                        .mark_upload_state(&row.id, "pending", None, Some(&detail), false);
                    if had_session {
                        let _ = h.cache.clear_all();
                    }
                    return Err(HomesteadError::SignedOut { detail });
                }
                Err(e) => {
                    let _ = h.cache.mark_upload_state(
                        &row.id,
                        "pending",
                        None,
                        Some(&e.to_string()),
                        false,
                    );
                    return Err(e);
                }
            }
        };

        // Phase 2: Commit linked record if configured.
        let mut created_record: Option<Record> = None;
        if let (Some(coll), Some(rid), Some(field)) = (
            row.record_collection.as_deref(),
            row.record_id.as_deref(),
            row.record_field.as_deref(),
        ) {
            let mut body_map: serde_json::Map<String, Value> = row
                .record_json
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            body_map.insert(field.to_string(), blob_info.path.clone().into());
            let body = Value::Object(body_map);

            match h
                .http
                .call("POST", &format!("v1/{coll}?id={rid}"), Some(&body), &[])
            {
                Ok(v) => {
                    created_record = Some(h.cache.put(&v)?);
                }
                Err(HomesteadError::Refused { status: 409, .. }) => {
                    // Created on an earlier attempt whose response was lost.
                    let v = h.http.call("GET", &format!("v1/{coll}/{rid}"), None, &[])?;
                    created_record = Some(h.cache.put(&v)?);
                }
                Err(HomesteadError::Refused { status: 403, detail }) => {
                    if let Some(w) = sync::waiting(h) {
                        let _ = h.cache.mark_upload_state(
                            &row.id,
                            "uploaded",
                            Some(&blob_info.path),
                            Some(&w.to_string()),
                            false,
                        );
                        return Err(w);
                    }
                    let msg = format!("{coll}/{rid}: {detail}");
                    let _ = h.cache.mark_upload_state(
                        &row.id,
                        "failed",
                        Some(&blob_info.path),
                        Some(&detail),
                        false,
                    );
                    remove_unsynced_optimistic_record(h, &row);
                    report.failed.push(msg.clone());
                    if let Some(sr) = sync_report.as_deref_mut() {
                        sr.refused.push(msg);
                        if !sr.changed.iter().any(|x| x == coll) {
                            sr.changed.push(coll.to_string());
                        }
                    }
                    continue;
                }
                Err(HomesteadError::Refused { status, detail })
                    if is_permanent_client_status(status) =>
                {
                    let msg = format!("{coll}/{rid}: {detail}");
                    let _ = h.cache.mark_upload_state(
                        &row.id,
                        "failed",
                        Some(&blob_info.path),
                        Some(&detail),
                        false,
                    );
                    remove_unsynced_optimistic_record(h, &row);
                    report.failed.push(msg.clone());
                    if let Some(sr) = sync_report.as_deref_mut() {
                        sr.refused.push(msg);
                        if !sr.changed.iter().any(|x| x == coll) {
                            sr.changed.push(coll.to_string());
                        }
                    }
                    continue;
                }
                Err(HomesteadError::SignedOut { detail }) => {
                    let _ = h.cache.mark_upload_state(
                        &row.id,
                        "uploaded",
                        Some(&blob_info.path),
                        Some(&detail),
                        false,
                    );
                    if had_session {
                        let _ = h.cache.clear_all();
                    }
                    return Err(HomesteadError::SignedOut { detail });
                }
                Err(e) => {
                    let _ = h.cache.mark_upload_state(
                        &row.id,
                        "uploaded",
                        Some(&blob_info.path),
                        Some(&e.to_string()),
                        false,
                    );
                    return Err(e);
                }
            }
        }

        // Phase 3: Seed media cache with the uploaded original & remove queue entry.
        seed_media_cache_from_upload(h, &staged_path, &blob_info);
        h.cache.delete_upload(&row.id, true)?;

        if let Some(sr) = sync_report.as_deref_mut() {
            sr.sent += 1;
            if let Some(ref c) = row.record_collection {
                if !sr.changed.contains(c) {
                    sr.changed.push(c.clone());
                }
            }
        }
        report.completed.push(CompletedUpload {
            upload_id: row.id,
            blob: blob_info,
            record: created_record,
        });
    }

    report.remaining = h.cache.active_upload_len()?;
    Ok(report)
}

pub(crate) fn flush_uploads(
    h: &Homestead,
    progress: Option<&dyn TransferProgress>,
) -> Result<UploadQueueReport> {
    let _g = h.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
    if h.has_declared_schema() {
        h.sync_schema()?;
    }
    flush_uploads_locked(h, None, progress)
}

pub(crate) fn retry_upload(h: &Homestead, upload_id: &str) -> Result<QueuedUpload> {
    let id = upload_id.trim();
    if id.is_empty() {
        return Err(invalid("upload_id is required"));
    }
    let row = h
        .cache
        .get_upload(id)?
        .ok_or_else(|| invalid(format!("queued upload \"{id}\" not found")))?;
    let next_state = if row.uploaded_blob.is_some() {
        "uploaded"
    } else {
        if !h.cache.upload_path(&row.staged_file).is_file() {
            return Err(invalid("staged upload file is missing and cannot be retried"));
        }
        "pending"
    };
    h.cache
        .mark_upload_state(id, next_state, None, None, false)?;
    if let (Some(coll), Some(rid), Some(field), Some(clean_json)) = (
        row.record_collection.as_deref(),
        row.record_id.as_deref(),
        row.record_field.as_deref(),
        row.record_json.as_deref(),
    ) {
        if h.cache.get(coll, rid)?.is_none() {
            put_optimistic_record(h, coll, rid, field, clean_json, id)?;
        }
    }
    let updated = h
        .cache
        .get_upload(id)?
        .ok_or_else(|| invalid("queued upload disappeared"))?;
    Ok(h.cache.to_queued_upload(updated))
}

pub(crate) fn cancel_upload(h: &Homestead, upload_id: &str) -> Result<bool> {
    let id = upload_id.trim();
    if id.is_empty() {
        return Err(invalid("upload_id is required"));
    }
    let Some(row) = h.cache.delete_upload(id, true)? else {
        return Ok(false);
    };
    remove_unsynced_optimistic_record(h, &row);
    if let (Some(coll), Some(rid)) = (&row.record_collection, &row.record_id) {
        let _ = h.cache.remove_outbox_for_record(coll, rid);
    }
    Ok(true)
}

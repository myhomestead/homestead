//! Keeping the local copy in step with the Homestead.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use rand::Rng;
use serde_json::Value;

use crate::cache::{record_of, Queued};
use crate::{
    invalid, media, readable_collections, ChangeListener, Homestead, HomesteadError, Record,
    Result, Status, SyncReport, Watcher,
};

const PAGE: usize = 500;
/// How long the Homestead holds a request open waiting for a change.
const WAIT_SECONDS: u32 = 25;

pub(crate) fn new_id() -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    let rest: String = (0..15)
        .map(|_| CHARS[rng.gen_range(0..CHARS.len())] as char)
        .collect();
    format!("h{rest}")
}

/// RFC 7396 JSON merge patch.
fn merge(target: &mut Value, patch: &Value) {
    match (target.as_object_mut(), patch.as_object()) {
        (Some(t), Some(p)) => {
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
        _ => *target = patch.clone(),
    }
}

fn object(json: &str) -> Result<serde_json::Map<String, Value>> {
    match serde_json::from_str(json) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(invalid("a record must be a JSON object")),
    }
}

/// When a call is refused with 403, it may be because the family hasn't
/// allowed the app yet. That isn't the change's fault: keep it.
pub(crate) fn waiting(h: &Homestead) -> Option<HomesteadError> {
    match h.status() {
        Status::WaitingForAdmin { .. } | Status::Declined { .. } => {
            Some(HomesteadError::WaitingForAdmin {
                detail: "waiting for an admin to allow this app for the family".into(),
            })
        }
        _ => None,
    }
}

pub(crate) fn create(h: &Homestead, collection: &str, json: &str) -> Result<Record> {
    let mut body = object(json)?;
    let id = match body.remove("id") {
        Some(Value::String(id)) if !id.is_empty() => id,
        _ => new_id(),
    };
    for k in ["path", "etag", "create_time", "update_time", "owner"] {
        body.remove(k);
    }
    let body = Value::Object(body);
    let mut local = body.clone();
    local["path"] = format!("{collection}/{id}").into();
    local["id"] = id.clone().into();
    let record = h.cache.put(&local)?;
    h.cache.queue("create", collection, &id, Some(&body))?;
    send_soon(h);
    Ok(record)
}

pub(crate) fn update(h: &Homestead, collection: &str, id: &str, patch: &str) -> Result<Record> {
    let patch = Value::Object(object(patch)?);
    let current = h
        .cache
        .get(collection, id)?
        .ok_or_else(|| invalid(format!("{collection}/{id} isn't in the local copy")))?;
    let mut v: Value = serde_json::from_str(&current.json).map_err(|e| invalid(e.to_string()))?;
    merge(&mut v, &patch);
    v["path"] = current.path.clone().into();
    v["etag"] = current.etag.clone().into();
    let record = h.cache.put(&v)?;
    h.cache.queue("update", collection, id, Some(&patch))?;
    send_soon(h);
    Ok(record)
}

pub(crate) fn delete(h: &Homestead, collection: &str, id: &str) -> Result<()> {
    let existing = h.cache.get(collection, id)?;
    let removed_blobs = existing
        .as_ref()
        .map(|r| media::extract_blob_paths_from_record_json(&r.json))
        .unwrap_or_default();

    // If this record is only an unsent queued upload, cancel the upload locally
    // instead of sending a pointless DELETE for a record the Homestead never saw.
    if existing.as_ref().is_none_or(|r| r.etag.is_empty()) {
        if let Some(up) = h.cache.find_upload_for_record(collection, id)? {
            h.cache.delete_upload(&up.id, true)?;
            h.cache.remove_outbox_for_record(collection, id)?;
            h.cache.remove(collection, id)?;
            return Ok(());
        }
    }

    h.cache.remove(collection, id)?;
    h.cache.queue("delete", collection, id, None)?;
    if !removed_blobs.is_empty() {
        let _ = media::prune_media_cache(h, &removed_blobs, false);
    }
    send_soon(h);
    Ok(())
}

/// Tries to send a change right away; if offline (or a sync is already
/// sending), it waits for the next sync.
fn send_soon(h: &Homestead) {
    if let Ok(_g) = h.sync_lock.try_lock() {
        if h.has_declared_schema() {
            let _ = h.sync_schema();
        }
        // What happened is told at the next sync.
        let mut carried = h.carried.lock().unwrap_or_else(|e| e.into_inner());
        let _ = push(h, &mut carried);
    }
}

/// Puts the Homestead's version of a record back in the copy.
fn restore(h: &Homestead, collection: &str, id: &str) -> Result<()> {
    match h
        .http
        .call("GET", &format!("v1/{collection}/{id}"), None, &[])
    {
        Ok(v) => {
            h.cache.put(&v)?;
        }
        Err(HomesteadError::Refused { status: 404, .. }) => h.cache.remove(collection, id)?,
        Err(e) => return Err(e),
    }
    Ok(())
}

/// Sends queued uploads and record changes in order. Stops (keeping the rest)
/// when offline.
fn push(h: &Homestead, report: &mut SyncReport) -> Result<()> {
    // Flush durable blob+record uploads before the record outbox so any offline
    // edits made to a queued photo record patch the newly created record.
    media::flush_uploads_locked(h, Some(report), None)?;

    while let Some(q) = h.cache.next_queued()? {
        match send(h, &q, report) {
            Ok(()) => report.sent += 1,
            Err(HomesteadError::Refused {
                status: 403,
                detail,
            }) => {
                if let Some(w) = waiting(h) {
                    return Err(w);
                }
                report
                    .refused
                    .push(format!("{}/{}: {detail}", q.collection, q.id));
                restore(h, &q.collection, &q.id)?;
            }
            Err(HomesteadError::Refused { status, detail }) if status != 401 => {
                report
                    .refused
                    .push(format!("{}/{}: {detail}", q.collection, q.id));
                restore(h, &q.collection, &q.id)?;
            }
            Err(e) => return Err(e),
        }
        h.cache.done(q.seq)?;
        if !report.changed.contains(&q.collection) {
            report.changed.push(q.collection.clone());
        }
    }
    Ok(())
}

fn send(h: &Homestead, q: &Queued, report: &mut SyncReport) -> Result<()> {
    let (c, id) = (&q.collection, &q.id);
    match q.op.as_str() {
        "create" => match h
            .http
            .call("POST", &format!("v1/{c}?id={id}"), q.body.as_ref(), &[])
        {
            Ok(v) => {
                h.cache.put(&v)?;
                Ok(())
            }
            // Sent before, but the answer was lost.
            Err(HomesteadError::Refused { status: 409, .. }) => restore(h, c, id),
            Err(e) => Err(e),
        },
        "update" => {
            let etag = h.cache.get(c, id)?.map(|r| r.etag).unwrap_or_default();
            let path = format!("v1/{c}/{id}");
            let headers: Vec<(&str, &str)> = if etag.is_empty() {
                vec![]
            } else {
                vec![("if-match", etag.as_str())]
            };
            match h.http.call("PATCH", &path, q.body.as_ref(), &headers) {
                Ok(v) => {
                    h.cache.put(&v)?;
                    Ok(())
                }
                // Someone changed it meanwhile: apply these fields on top of
                // their version.
                Err(HomesteadError::Refused { status: 412, .. }) => {
                    let latest = h.http.call("GET", &path, None, &[])?;
                    let tag = latest["etag"].as_str().unwrap_or("*").to_string();
                    let v = h
                        .http
                        .call("PATCH", &path, q.body.as_ref(), &[("if-match", &tag)])?;
                    h.cache.put(&v)?;
                    report.merged += 1;
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        "delete" => match h.http.call("DELETE", &format!("v1/{c}/{id}"), None, &[]) {
            Ok(_) | Err(HomesteadError::Refused { status: 404, .. }) => Ok(()),
            Err(e) => Err(e),
        },
        other => Err(invalid(format!("unknown queued change {other}"))),
    }
}

/// Everything in a collection, page by page.
fn list_all(h: &Homestead, collection: &str) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let mut path = format!("v1/{collection}?max_page_size={PAGE}");
        if let Some(t) = &token {
            path.push_str(&format!("&page_token={}", crate::http::encode(t)));
        }
        let v = h.http.call("GET", &path, None, &[])?;
        out.extend(v["results"].as_array().cloned().unwrap_or_default());
        match v["next_page_token"].as_str() {
            Some(t) if !t.is_empty() => token = Some(t.to_string()),
            _ => return Ok(out),
        }
    }
}

/// Reconciles one local collection against the Homestead (`list_all`), dropping
/// records that are no longer visible (unless queued in outbox or upload_queue)
/// and collecting any blob paths from dropped records for media cache cleanup.
fn reconcile_collection(
    h: &Homestead,
    c: &str,
    report: &mut SyncReport,
    removed_blobs: &mut HashSet<String>,
) -> Result<()> {
    let records = match list_all(h, c) {
        Ok(r) => r,
        Err(HomesteadError::Refused {
            status: 403,
            detail,
        }) => {
            if let Some(w) = waiting(h) {
                return Err(w);
            }
            // Access to this collection was revoked: clear non-queued local rows
            // so revoked private data does not linger offline.
            for local in h.cache.list(c)? {
                if !h.cache.has_queued(c, &local.id)? {
                    removed_blobs.extend(media::extract_blob_paths_from_record_json(&local.json));
                    h.cache.remove(c, &local.id)?;
                }
            }
            if !report.changed.iter().any(|x| x == c) {
                report.changed.push(c.to_string());
            }
            let _ = detail;
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let keep: Vec<String> = records
        .iter()
        .filter_map(|r| record_of(r).ok().map(|r| r.id))
        .collect();
    for local in h.cache.list(c)? {
        if !keep.contains(&local.id) && !h.cache.has_queued(c, &local.id)? {
            removed_blobs.extend(media::extract_blob_paths_from_record_json(&local.json));
            h.cache.remove(c, &local.id)?;
        }
    }
    for r in &records {
        h.cache.put(r)?;
    }
    if !report.changed.iter().any(|x| x == c) {
        report.changed.push(c.to_string());
    }
    Ok(())
}

/// Brings the copy up to date: everything the first time, then the change
/// feed. `wait` holds the first feed request open for a change.
fn pull(h: &Homestead, wait: u32, report: &mut SyncReport) -> Result<()> {
    let collections = readable_collections(&h.config.scopes);
    let note = |c: &str, report: &mut SyncReport| {
        if !report.changed.iter().any(|x| x == c) {
            report.changed.push(c.to_string());
        }
    };
    let mut removed_blobs: HashSet<String> = HashSet::new();
    let mut check_unreferenced = false;
    let mut permissions_refreshed = false;

    let mut cursor = h.cache.meta("cursor")?;
    if cursor.is_none() {
        // Note the feed's position first, so nothing made while listing is
        // missed; replaying it later is harmless.
        let start = h.http.call("GET", "v1/changes", None, &[])?;
        let start = start["next_cursor"].as_str().unwrap_or("0").to_string();
        if h.refresh_permissions().is_ok() {
            permissions_refreshed = true;
        }
        for c in &collections {
            reconcile_collection(h, c, report, &mut removed_blobs)?;
        }
        h.cache.set_meta("cursor", &start)?;
        cursor = Some(start);
        check_unreferenced = true;
    }
    let mut cursor = cursor.expect("set");
    let mut first = true;
    loop {
        let mut path = format!("v1/changes?since={cursor}&max_page_size={PAGE}");
        if first && wait > 0 {
            path.push_str(&format!("&wait={wait}"));
        }
        let v = h
            .http
            .call_with("GET", &path, None, &[], first && wait > 0)?;
        first = false;
        let results = v["results"].as_array().cloned().unwrap_or_default();
        for change in &results {
            if change["op"].as_str() == Some("reset") {
                if h.refresh_permissions().is_ok() {
                    permissions_refreshed = true;
                }
                let listed: Vec<String> = change["collections"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect();
                let reset_all = listed.is_empty() || listed.iter().any(|c| c == "*");
                let to_reconcile: Vec<String> = if reset_all {
                    collections.clone()
                } else {
                    collections
                        .iter()
                        .filter(|c| listed.iter().any(|x| x == *c))
                        .cloned()
                        .collect()
                };
                for c in to_reconcile {
                    reconcile_collection(h, &c, report, &mut removed_blobs)?;
                }
                check_unreferenced = true;
                continue;
            }
            let Some((c, id)) = change["path"].as_str().and_then(|p| p.split_once('/')) else {
                continue;
            };
            if !collections.iter().any(|x| x == c) || h.cache.has_queued(c, id)? {
                continue;
            }
            match change["op"].as_str() {
                Some("upsert") => {
                    h.cache.put(&change["record"])?;
                }
                Some("remove") => {
                    if let Some(local) = h.cache.get(c, id)? {
                        removed_blobs
                            .extend(media::extract_blob_paths_from_record_json(&local.json));
                    }
                    h.cache.remove(c, id)?;
                }
                _ => continue,
            }
            note(c, report);
        }
        if let Some(next) = v["next_cursor"].as_str() {
            cursor = next.to_string();
            h.cache.set_meta("cursor", &cursor)?;
        }
        if results.len() < PAGE {
            if check_unreferenced || permissions_refreshed || !removed_blobs.is_empty() {
                let _ = media::prune_media_cache(h, &removed_blobs, check_unreferenced);
            }
            return Ok(());
        }
    }
}

pub(crate) fn sync(h: &Homestead, wait: u32) -> Result<SyncReport> {
    let _g = h.sync_lock.lock().unwrap_or_else(|e| e.into_inner());
    let had_session = h.http.session().is_some();
    let res = (|| -> Result<SyncReport> {
        if h.has_declared_schema() {
            h.sync_schema()?;
        }
        let mut report = std::mem::take(&mut *h.carried.lock().unwrap_or_else(|e| e.into_inner()));
        push(h, &mut report)?;
        pull(h, wait, &mut report)?;
        report.changed.sort();
        Ok(report)
    })();
    if let Err(HomesteadError::SignedOut { .. }) = &res {
        if had_session {
            let _ = h.cache.clear_all();
        }
    }
    res
}

pub(crate) fn watch(h: Arc<Homestead>, listener: Arc<dyn ChangeListener>) -> Arc<Watcher> {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    std::thread::spawn(move || {
        let mut last = h.status();
        listener.on_status(last.clone());
        let mut backoff = 2;
        let mut wait = 0; // the first sync answers at once
        while !flag.load(Ordering::Relaxed) {
            let outcome = sync(&h, wait);
            if flag.load(Ordering::Relaxed) {
                break;
            }
            let now = match &outcome {
                Ok(_) => {
                    backoff = 2;
                    wait = WAIT_SECONDS;
                    if matches!(last, Status::Connected { .. }) {
                        last.clone()
                    } else {
                        h.status()
                    }
                }
                Err(_) => h.status(),
            };
            if now != last {
                listener.on_status(now.clone());
                last = now;
            }
            match outcome {
                Ok(report) => {
                    if !report.changed.is_empty() || report.sent > 0 || !report.refused.is_empty() {
                        listener.on_sync(report);
                    }
                }
                Err(HomesteadError::SignedOut { .. }) => break,
                Err(HomesteadError::WaitingForAdmin { .. }) => {
                    pause(&flag, 15);
                }
                Err(_) => {
                    pause(&flag, backoff);
                    backoff = (backoff * 2).min(60);
                }
            }
        }
    });
    Arc::new(Watcher { stop })
}

/// Sleeps, waking early when stopped.
fn pause(flag: &AtomicBool, seconds: u64) {
    for _ in 0..seconds * 10 {
        if flag.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_patches() {
        let mut v = json!({"a": 1, "b": {"c": 2, "d": 3}});
        merge(&mut v, &json!({"a": null, "b": {"c": 5}, "e": [1]}));
        assert_eq!(v, json!({"b": {"c": 5, "d": 3}, "e": [1]}));
    }

    #[test]
    fn ids_are_lowercase_and_start_with_a_letter() {
        let id = new_id();
        assert!(id.starts_with('h') && id.len() == 16);
        assert!(id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
    }
}

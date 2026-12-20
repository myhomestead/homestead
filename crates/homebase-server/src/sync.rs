//! The change feed for native apps, and the access log.
//!
//! `GET /v1/changes?since=<cursor>&max_page_size=100&wait=30`
//!
//! A native app lists what it needs once, then follows the feed: each entry
//! is a record the caller can see, after a change, or `remove` when it
//! was deleted or the caller can no longer see it. `next_cursor` goes in
//! the next call's `since`. Without `since`, it answers at once with the
//! current cursor, to start from after a full list. With `wait` (up to 30
//! seconds), it waits for something new instead of answering with nothing.
//!
//! `GET /v1/access-log?principal=&days=7` (admins): per day, what each app
//! or guest read and changed, by collection.

use std::time::Duration;

use axum::extract::{Query, State};
use homestead_core::access::{app_allows_record_verb, RecordVerb};
use homestead_core::{Error, Principal};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ops, ApiError, ApiResult, AppState, Hub};

#[derive(Deserialize)]
pub struct FeedQuery {
    since: Option<i64>,
    max_page_size: Option<i64>,
    wait: Option<u64>,
}

pub async fn changes(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<FeedQuery>,
) -> ApiResult {
    if matches!(who, Principal::Share { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "shared pages don't sync".into(),
        )));
    }
    let Some(since) = q.since else {
        return ok_json(
            json!({"results": [], "next_cursor": hub.store.latest_change()?.to_string()}),
        );
    };
    let limit = q.max_page_size.unwrap_or(100).clamp(1, 500);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(q.wait.unwrap_or(0).min(30));
    loop {
        let (results, cursor, scanned_all) = page(&hub, &who, since, limit)?;
        if !results.is_empty() || tokio::time::Instant::now() >= deadline || !scanned_all {
            return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// One page of the feed. Changes the caller can't see are skipped, but
/// the cursor still moves past them.
fn page(
    hub: &Hub,
    who: &Principal,
    since: i64,
    limit: i64,
) -> Result<(Vec<Value>, i64, bool), ApiError> {
    let rows = hub.store.changes_after(since, limit * 4)?;
    let scanned_all = (rows.len() as i64) < limit * 4;
    let mut cursor = since;
    let mut out = Vec::new();
    for row in rows {
        if out.len() as i64 >= limit {
            return Ok((out, cursor, false));
        }
        cursor = row.seq;

        if row.collection == "operations" {
            let op_actor = row
                .snapshot
                .get("metadata")
                .and_then(|m| m.get("actor"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let can_see_op = matches!(
                who,
                Principal::Person {
                    role: homestead_core::Role::Admin,
                    ..
                }
            ) || who.path() == op_actor;
            if !can_see_op {
                continue;
            }
            let path = format!("operations/{}", row.id);
            let mut entry = json!({
                "op": "upsert",
                "path": path,
                "collection": "operations",
                "id": row.id,
                "time": row.time,
                "record": row.snapshot,
            });
            entry["cursor"] = row.seq.to_string().into();
            out.push(entry);
            continue;
        }

        if let Principal::App { scopes, .. } = who {
            if !app_allows_record_verb(scopes, &row.collection, RecordVerb::Read) {
                continue;
            }
        }
        let path = format!("{}/{}", row.collection, row.id);
        let now_visible = row.op != "delete"
            && hub.store.can_read_snapshot(
                who,
                &row.collection,
                &row.collection,
                &row.snapshot,
            )?;
        let entry = if now_visible {
            let mut record = if row.collection == "people" {
                ops::project_guest_person_snapshot(who, row.snapshot.clone())
            } else {
                row.snapshot.clone()
            };
            hub.store
                .redact_snapshot_for_actor(who, &row.collection, &mut record)?;
            json!({"op": "upsert", "path": path, "time": row.time, "record": record})
        } else {
            let was = if row.op == "delete" {
                hub.store.can_read_snapshot(
                    who,
                    &row.collection,
                    &row.collection,
                    &row.snapshot,
                )?
            } else {
                let before = hub.store.snapshot_at_before(
                    &row.collection,
                    &row.id,
                    row.revision - 1,
                    row.seq,
                )?;
                match before.as_ref() {
                    Some(prev) if prev.get("delete_time").is_none() => hub
                        .store
                        .can_read_snapshot(who, &row.collection, &row.collection, prev)?,
                    _ => false,
                }
            };
            if !was {
                continue;
            }
            json!({"op": "remove", "path": path, "time": row.time})
        };
        let mut entry = entry;
        entry["cursor"] = row.seq.to_string().into();
        out.push(entry);
    }
    Ok((out, cursor, scanned_all))
}

#[derive(Deserialize)]
pub struct AccessQuery {
    principal: Option<String>,
    days: Option<i64>,
}

pub async fn access_log(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<AccessQuery>,
) -> ApiResult {
    who.require_admin()?;
    let days = q.days.unwrap_or(7).clamp(1, 90);
    ok_json(json!({"results": hub.store.access_log(q.principal.as_deref(), days)?}))
}

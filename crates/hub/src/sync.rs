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

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use homestead_core::bindings::{self, Binding};
use homestead_core::{Access, Collection, Error, Principal};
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
    headers: HeaderMap,
) -> ApiResult {
    if matches!(who, Principal::Share { .. }) {
        return Err(ApiError(Error::PermissionDenied(
            "shared pages don't sync".into(),
        )));
    }
    let schema_ver = crate::schema_version(&headers)?;
    let Some(since) = q.since else {
        return ok_json(
            json!({"results": [], "next_cursor": hub.store.latest_change()?.to_string()}),
        );
    };
    let limit = q.max_page_size.unwrap_or(100).clamp(1, 500);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(q.wait.unwrap_or(0).min(30));
    loop {
        let (results, cursor, scanned_all) = page(&hub, &who, since, limit, schema_ver)?;
        if !results.is_empty() || tokio::time::Instant::now() >= deadline || !scanned_all {
            return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn snapshot_visible_under_binding(
    who: &Principal,
    binding: &Binding,
    snap: &Value,
) -> Result<bool, Error> {
    let owner = snap
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or("household");
    if !who.can_see_owner(owner) {
        return Ok(false);
    }
    bindings::snapshot_matches_binding(binding, snap)
}

struct AppSyncBindings {
    app_namespace: String,
    /// App-local collection names that have an active binding (so they are not
    /// shadowed by direct passthrough on a household collection of the same name).
    bound_app_collections: HashSet<String>,
    /// Active readable bindings grouped by `target_collection`.
    by_target: HashMap<String, Vec<(Binding, Option<Collection>)>>,
}

fn load_app_sync_bindings(
    hub: &Hub,
    who: &Principal,
    schema_version: Option<u32>,
) -> Result<Option<AppSyncBindings>, Error> {
    let Principal::App { id, extensions, .. } = who else {
        return Ok(None);
    };
    let active = hub.store.active_bindings_for_app(id, schema_version)?;
    let all_app_bindings = hub.store.bindings(Some(id), None)?;
    let app_namespace = ops::app_namespace_for(id, extensions);
    let mut bound_app_collections = HashSet::with_capacity(all_app_bindings.len());
    for b in &all_app_bindings {
        bound_app_collections.insert(b.app_collection.clone());
    }
    let mut by_target: HashMap<String, Vec<(Binding, Option<Collection>)>> = HashMap::new();
    for binding in active {
        bound_app_collections.insert(binding.app_collection.clone());
        if !who.can(Access::Read, &binding.app_collection) {
            continue;
        }
        let app_schema =
            ops::app_collection_schema(hub, id, binding.schema_version, &binding.app_collection)?;
        by_target
            .entry(binding.target_collection.clone())
            .or_default()
            .push((binding, app_schema));
    }
    Ok(Some(AppSyncBindings {
        app_namespace,
        bound_app_collections,
        by_target,
    }))
}

/// One page of the feed. Changes the caller can't see are skipped, but
/// the cursor still moves past them.
fn page(
    hub: &Hub,
    who: &Principal,
    since: i64,
    limit: i64,
    schema_version: Option<u32>,
) -> Result<(Vec<Value>, i64, bool), ApiError> {
    let app_bindings = load_app_sync_bindings(hub, who, schema_version)?;
    let rows = hub.store.changes_after(since, limit * 4)?;
    let scanned_all = (rows.len() as i64) < limit * 4;
    let mut cursor = since;
    let mut out = Vec::new();
    for row in rows {
        if out.len() as i64 >= limit {
            return Ok((out, cursor, false));
        }
        cursor = row.seq;

        if let Some(ref ab) = app_bindings {
            if let Some(targets) = ab.by_target.get(&row.collection) {
                for (binding, app_schema) in targets {
                    let path = format!("{}/{}", binding.app_collection, row.id);
                    let now_visible = row.op != "delete"
                        && snapshot_visible_under_binding(who, binding, &row.snapshot)?;
                    if now_visible {
                        let projected = bindings::project_snapshot(
                            binding,
                            &ab.app_namespace,
                            row.snapshot.clone(),
                            app_schema.as_ref(),
                        );
                        out.push(json!({
                            "op": "upsert",
                            "path": path,
                            "time": row.time,
                            "record": projected,
                            "cursor": row.seq.to_string(),
                        }));
                    } else {
                        let before = hub.store.snapshot_at_before(
                            &row.collection,
                            &row.id,
                            row.revision - 1,
                            row.seq,
                        )?;
                        let was_visible = match before.as_ref() {
                            Some(prev) if prev.get("delete_time").is_none() => {
                                snapshot_visible_under_binding(who, binding, prev)?
                            }
                            _ => false,
                        };
                        if was_visible {
                            out.push(json!({
                                "op": "remove",
                                "path": path,
                                "time": row.time,
                                "cursor": row.seq.to_string(),
                            }));
                        }
                    }
                }
                continue;
            }
            if ab.bound_app_collections.contains(&row.collection) {
                // This app binds `row.collection` to a different target; do not leak
                // an unrelated household collection that happens to share the name.
                continue;
            }
        }

        if !who.can(Access::Read, &row.collection) {
            continue;
        }
        let owner = row
            .snapshot
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or("household");
        let path = format!("{}/{}", row.collection, row.id);
        let entry = if who.can_see_owner(owner) {
            if row.op == "delete" {
                json!({"op": "remove", "path": path, "time": row.time})
            } else {
                json!({"op": "upsert", "path": path, "time": row.time, "record": row.snapshot})
            }
        } else {
            // Visible before this change but not after: tell the app to drop it.
            let before = hub.store.snapshot_at_before(
                &row.collection,
                &row.id,
                row.revision - 1,
                row.seq,
            )?;
            let was = before
                .as_ref()
                .and_then(|b| b.get("owner").and_then(Value::as_str))
                .is_some_and(|o| who.can_see_owner(o));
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

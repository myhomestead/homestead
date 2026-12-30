//! Real-time change feed (long-poll & Server-Sent Events) and access log.
//!
//! - `GET /v1/changes?since=<cursor>&max_page_size=100&wait=30` (long-poll with zero-latency wakeup)
//! - `GET /v1/changes:stream?collections=tasks,receipts&filter=<CEL>&since=<cursor>` (SSE push)
//!   Also supports the standard `Last-Event-ID` header for lossless reconnect resumption.
//! - `GET /v1/access-log?principal=&days=7` (admins): per-day app/guest read & write counts.

use std::collections::HashSet;
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use homestead_core::access::{app_allows_record_verb, RecordVerb};
use homestead_core::filter::{self, Expr};
use homestead_core::{Error, Principal};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{raw_token, require_read, Auth};
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

#[derive(Deserialize)]
pub struct FeedQuery {
    since: Option<i64>,
    max_page_size: Option<i64>,
    wait: Option<u64>,
    parent: Option<String>,
}

#[derive(Deserialize)]
pub struct StreamQuery {
    since: Option<i64>,
    collections: Option<String>,
    filter: Option<String>,
    parent: Option<String>,
}

pub async fn changes(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<FeedQuery>,
) -> ApiResult {
    let parent_prefix = q
        .parent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_matches('/').to_string());
    let Some(since) = q.since else {
        return ok_json(
            json!({"results": [], "next_cursor": hub.store.latest_change()?.to_string()}),
        );
    };
    let limit = q.max_page_size.unwrap_or(100).clamp(1, 500);
    let wait_secs = q.wait.unwrap_or(0).min(30);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
    let mut rx = hub.subscribe_changes();
    let mut cursor = since;

    loop {
        let (results, next_cursor, scanned_all) = page(
            &hub,
            &who,
            cursor,
            limit,
            None,
            None,
            parent_prefix.as_deref(),
        )?;
        cursor = next_cursor;
        if !results.is_empty() || wait_secs == 0 || !scanned_all {
            return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
        }
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() {
                    return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                return ok_json(json!({"results": results, "next_cursor": cursor.to_string()}));
            }
        }
    }
}

/// Real-time Server-Sent Events stream (`GET /v1/changes:stream`).
///
/// Auth: Bearer token header or session cookie only (never query-string tokens).
/// When `since` and `Last-Event-ID` are both omitted, emits an immediate `event: ready`
/// with the current cursor and streams only new changes from that point forward.
pub async fn stream(
    State(hub): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<StreamQuery>,
) -> Result<Response, ApiError> {
    let who = require_read(&hub, &headers)?;
    let token_str = raw_token(&headers)
        .ok_or_else(|| ApiError(Error::Unauthenticated("sign in first".into())))?
        .to_string();

    // Parse optional `collections` CSV filter.
    let collections: Option<HashSet<String>> = match q
        .collections
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "*")
    {
        Some(raw) => {
            let mut set = HashSet::new();
            for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if part == "*" {
                    set.clear();
                    break;
                }
                if part != "operations" && part != "proposals" {
                    hub.store.collection(part)?;
                }
                set.insert(part.to_string());
            }
            if set.is_empty() {
                None
            } else {
                Some(set)
            }
        }
        None => None,
    };

    // Parse optional AEP-160 CEL `filter` upfront and enforce Permissions v2 redacted-field guard.
    let filter_raw = q
        .filter
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let parsed_filter: Option<Expr> = match filter_raw.as_deref() {
        Some(raw) => {
            let expr = filter::parse(raw)?;
            let check_colls: Vec<String> = match &collections {
                Some(set) => set
                    .iter()
                    .filter(|c| !matches!(c.as_str(), "operations" | "proposals"))
                    .cloned()
                    .collect(),
                None => hub
                    .store
                    .collections()?
                    .into_iter()
                    .map(|c| c.name)
                    .collect(),
            };
            for coll in &check_colls {
                hub.store.check_filter_redaction(&who, coll, raw)?;
            }
            expr
        }
        None => None,
    };

    // Determine initial cursor: explicit `?since=` > `Last-Event-ID` header > tail from latest.
    let resume_cursor: Option<i64> = match q.since {
        Some(s) => Some(s),
        None => match headers
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(
                raw.parse::<i64>()
                    .map_err(|_| ApiError(Error::invalid("Last-Event-ID must be an integer cursor")))?,
            ),
            None => None,
        },
    };

    // Subscribe BEFORE reading `latest_change()` so zero writes can slip between snapshot & listen.
    let mut rx = hub.subscribe_changes();
    let initial_cursor = match resume_cursor {
        Some(c) => c,
        None => hub.store.latest_change()?,
    };

    let parent_prefix = q
        .parent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_matches('/').to_string());

    let (tx, mpsc_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let hub_bg = hub.clone();

    tokio::spawn(async move {
        let mut cursor = initial_cursor;
        let ready = Event::default()
            .id(cursor.to_string())
            .event("ready")
            .data(json!({ "cursor": cursor.to_string() }).to_string());
        if tx.send(Ok(ready)).await.is_err() {
            return;
        }

        let mut auth_tick = tokio::time::interval(Duration::from_secs(20));
        auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume initial immediate tick.
        auth_tick.tick().await;

        let mut active_principal = who;
        let mut drain_immediately = resume_cursor.is_some();

        loop {
            if !drain_immediately {
                tokio::select! {
                    biased;
                    _ = tx.closed() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    _ = auth_tick.tick() => {
                        match hub_bg.store.authenticate(&token_str) {
                            Ok(fresh) => active_principal = fresh,
                            Err(_) => {
                                let err_ev = Event::default()
                                    .event("error")
                                    .data(json!({
                                        "status": 401,
                                        "code": "unauthenticated",
                                        "detail": "token expired or revoked"
                                    }).to_string());
                                let _ = tx.send(Ok(err_ev)).await;
                                return;
                            }
                        }
                        continue;
                    }
                }
                // Re-authenticate on wakeup so revoked/expired tokens never receive new events.
                match hub_bg.store.authenticate(&token_str) {
                    Ok(fresh) => active_principal = fresh,
                    Err(_) => {
                        let err_ev = Event::default()
                            .event("error")
                            .data(json!({
                                "status": 401,
                                "code": "unauthenticated",
                                "detail": "token expired or revoked"
                            }).to_string());
                        let _ = tx.send(Ok(err_ev)).await;
                        return;
                    }
                }
            }
            drain_immediately = false;

            loop {
                let page_res = page(
                    &hub_bg,
                    &active_principal,
                    cursor,
                    100,
                    collections.as_ref(),
                    parsed_filter.as_ref(),
                    parent_prefix.as_deref(),
                );
                let (events, next_cursor, scanned_all) = match page_res {
                    Ok(v) => v,
                    Err(e) => {
                        let err_ev = Event::default()
                            .event("error")
                            .data(json!({ "detail": e.0.to_string() }).to_string());
                        let _ = tx.send(Ok(err_ev)).await;
                        return;
                    }
                };
                cursor = next_cursor;
                for item in events {
                    let op_name = item
                        .get("op")
                        .and_then(Value::as_str)
                        .unwrap_or("upsert");
                    let ev_id = item
                        .get("cursor")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let ev = Event::default()
                        .id(ev_id)
                        .event(op_name)
                        .data(item.to_string());
                    if tx.send(Ok(ev)).await.is_err() {
                        return;
                    }
                }
                if scanned_all {
                    break;
                }
            }
        }
    });

    let mut resp = Sse::new(MpscEventStream { rx: mpsc_rx })
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(20)).text("keepalive"))
        .into_response();
    let h = resp.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(resp)
}

pub(crate) struct MpscEventStream {
    pub(crate) rx: tokio::sync::mpsc::Receiver<Result<Event, Infallible>>,
}

impl Stream for MpscEventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Evaluates whether a redacted snapshot is readable and matches an optional CEL filter.
fn snapshot_matches(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    raw_snapshot: &Value,
    cel_filter: Option<&Expr>,
) -> Result<Option<Value>, ApiError> {
    if !hub
        .store
        .can_read_snapshot(who, collection, collection, raw_snapshot)?
    {
        return Ok(None);
    }
    let mut record = raw_snapshot.clone();
    hub.store
        .redact_snapshot_for_actor(who, collection, &mut record)?;
    if let Some(expr) = cel_filter {
        if !filter::eval(expr, &record) {
            return Ok(None);
        }
    }
    Ok(Some(record))
}

/// One page of the feed. Changes the caller can't see (or filtered out) are skipped,
/// while the cursor advances past them.
fn page(
    hub: &Hub,
    who: &Principal,
    since: i64,
    limit: i64,
    collections: Option<&HashSet<String>>,
    cel_filter: Option<&Expr>,
    parent_prefix: Option<&str>,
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

        if let Some(allowed) = collections {
            if !allowed.contains(&row.collection) {
                continue;
            }
        }

        if row.collection == "operations" {
            if parent_prefix.is_some() {
                continue;
            }
            let op_actor = row
                .snapshot
                .get("metadata")
                .and_then(|m| m.get("actor"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let can_see_op =
                matches!(who, Principal::Superuser { .. }) || who.path() == op_actor;
            if !can_see_op {
                continue;
            }
            if let Some(expr) = cel_filter {
                if !filter::eval(expr, &row.snapshot) {
                    continue;
                }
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

        if row.collection == "proposals" {
            if parent_prefix.is_some() {
                continue;
            }
            if !hub.store.can_view_proposal_snapshot(who, &row.snapshot) {
                continue;
            }
            if let Some(expr) = cel_filter {
                if !filter::eval(expr, &row.snapshot) {
                    continue;
                }
            }
            let path = format!("proposals/{}", row.id);
            let mut entry = json!({
                "op": "upsert",
                "path": path,
                "collection": "proposals",
                "id": row.id,
                "time": row.time,
                "record": row.snapshot,
            });
            entry["cursor"] = row.seq.to_string().into();
            out.push(entry);
            continue;
        }

        if let Some(prefix) = parent_prefix {
            let matches_parent = row.parent == prefix
                || row
                    .parent
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'));
            if !matches_parent {
                continue;
            }
        }

        if let Principal::App { scopes, .. } = who {
            if !app_allows_record_verb(scopes, &row.collection, RecordVerb::Read) {
                continue;
            }
        }
        let path = if row.path.is_empty() {
            format!("{}/{}", row.collection, row.id)
        } else {
            row.path.clone()
        };
        let visible_record = if row.op != "delete" {
            snapshot_matches(hub, who, &row.collection, &row.snapshot, cel_filter)?
        } else {
            None
        };
        let mut entry = if let Some(record) = visible_record {
            json!({
                "op": "upsert",
                "path": path,
                "collection": row.collection,
                "id": row.id,
                "time": row.time,
                "record": record,
            })
        } else {
            let was = if row.op == "delete" {
                snapshot_matches(hub, who, &row.collection, &row.snapshot, cel_filter)?.is_some()
            } else {
                let before = hub.store.snapshot_at_path_before(
                    &path,
                    row.revision - 1,
                    row.seq,
                )?;
                match before.as_ref() {
                    Some(prev) if prev.get("delete_time").is_none() => {
                        snapshot_matches(hub, who, &row.collection, prev, cel_filter)?.is_some()
                    }
                    _ => false,
                }
            };
            if !was {
                continue;
            }
            json!({
                "op": "remove",
                "path": path,
                "collection": row.collection,
                "id": row.id,
                "time": row.time,
            })
        };
        if !row.parent.is_empty() {
            entry["parent"] = row.parent.clone().into();
        }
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

/// Starts a lightweight background change & schema poller when backed by a remote database
/// (e.g. Turso / libSQL), so SSE `/v1/changes:stream`, long-polling `/v1/changes`, MCP
/// subscriptions, and in-memory group/policy caches stay synchronized across stateless replicas.
///
/// No-op for local single-process SQLite databases. Controlled via
/// `HOMESTEAD_REMOTE_POLL_INTERVAL_MS` (default `1000` ms, `0` disables).
pub(crate) fn start_remote_change_poller(hub: std::sync::Arc<Hub>) {
    if !hub.store.db_backend().is_remote() {
        return;
    }
    let interval_ms = std::env::var("HOMESTEAD_REMOTE_POLL_INTERVAL_MS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(1_000);
    if interval_ms == 0 {
        return;
    }
    start_remote_change_poller_with_interval(
        hub,
        Duration::from_millis(interval_ms.clamp(50, 30_000)),
    );
}

pub(crate) fn start_remote_change_poller_with_interval(
    hub: std::sync::Arc<Hub>,
    interval: Duration,
) {
    if !hub.store.db_backend().is_remote() {
        return;
    }
    let weak = std::sync::Arc::downgrade(&hub);
    let mut last_fp = hub.store.schema_fingerprint().unwrap_or_default();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        ticker.tick().await; // consume immediate initial tick
        loop {
            ticker.tick().await;
            let Some(hub) = weak.upgrade() else {
                break;
            };
            let hub_bg = std::sync::Arc::clone(&hub);
            let snapshot = tokio::task::spawn_blocking(move || {
                let seq = hub_bg.store.latest_change().ok();
                let fp = hub_bg.store.schema_fingerprint().ok();
                (seq, fp)
            })
            .await;
            let Ok((seq_opt, fp_opt)) = snapshot else {
                continue;
            };
            let mut saw_remote_mutation = false;
            if let Some(seq) = seq_opt {
                if hub.notify_remote_change_seq(seq) {
                    saw_remote_mutation = true;
                    hub.hooks.wake_http_dispatcher();
                }
            }
            if let Some(fp) = fp_opt {
                if fp != last_fp {
                    last_fp = fp;
                    saw_remote_mutation = true;
                    hub.notify_remote_schema_change();
                }
            }
            if saw_remote_mutation {
                hub.store.invalidate_caches();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::any::Any;
    use std::sync::Arc;
    use std::time::Duration;

    use homestead_core::{
        Collection, DbBackend, DbExecutor, DbFuture, DbTransaction, Field, Kind, SqlDialect,
        SqlRow, SqlValue, SqliteBackend, Store,
    };

    use crate::{Config, Hub};

    #[derive(Debug)]
    struct SharedRemoteSim(SqliteBackend);

    impl DbExecutor for SharedRemoteSim {
        fn dialect(&self) -> SqlDialect {
            self.0.dialect()
        }
        fn execute<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, u64> {
            self.0.execute(sql, params)
        }
        fn execute_batch<'a>(&'a self, sql: &'a str) -> DbFuture<'a, ()> {
            self.0.execute_batch(sql)
        }
        fn query<'a>(&'a self, sql: &'a str, params: &'a [SqlValue]) -> DbFuture<'a, Vec<SqlRow>> {
            self.0.query(sql, params)
        }
        fn last_insert_rowid<'a>(&'a self) -> DbFuture<'a, i64> {
            self.0.last_insert_rowid()
        }
    }

    impl DbBackend for SharedRemoteSim {
        fn kind(&self) -> &'static str {
            "remote-sim"
        }
        fn describe(&self) -> String {
            "remote-sim".into()
        }
        fn is_remote(&self) -> bool {
            true
        }
        fn begin<'a>(&'a self) -> DbFuture<'a, Box<dyn DbTransaction>> {
            self.0.begin()
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    #[tokio::test]
    async fn remote_poller_wakes_change_and_schema_watchers_on_peer_writes() {
        let dir_a = std::env::temp_dir().join(format!("hs-sync-a-{}", homestead_core::ids::random(8)));
        let dir_b = std::env::temp_dir().join(format!("hs-sync-b-{}", homestead_core::ids::random(8)));
        let shared: Arc<dyn DbBackend> =
            Arc::new(SharedRemoteSim(SqliteBackend::open_in_memory().unwrap()));

        let store_a = Store::open_with_db(Arc::clone(&shared), dir_a.clone()).unwrap();
        let store_b = Store::open_with_db(Arc::clone(&shared), dir_b.clone()).unwrap();

        let hub_a = Arc::new(
            Hub::new(
                store_a,
                Config {
                    origin: "http://localhost:8787".into(),
                    setup_code: None,
                    sandbox: None,
                    local_key: None,
                },
            )
            .unwrap(),
        );
        hub_a.set_shared();
        super::start_remote_change_poller_with_interval(
            Arc::clone(&hub_a),
            Duration::from_millis(50),
        );

        let mut changes_rx = hub_a.subscribe_changes();
        let mut schema_rx = hub_a.subscribe_schema_changes();

        // Peer replica registers a collection and creates a record directly in the shared DB.
        let su = store_b
            .upsert_superuser("admin@grace.org", "super-secret-pw", Some("Admin"), "test")
            .unwrap();
        store_b
            .register_collection(
                &Collection {
                    name: "events".into(),
                    parent: None,
                    type_name: "event".into(),
                    id_prefix: "ev".into(),
                    description: "Events".into(),
                    fields: vec![Field {
                        name: "title".into(),
                        kind: Kind::String {
                            min_length: None,
                            max_length: None,
                            pattern: None,
                        },
                        required: true,
                        description: String::new(),
                        searchable: Some(true),
                        default: None,
                        default_now: false,
                        immutable: false,
                    }],
                    policy: None,
                },
                &su.path,
            )
            .unwrap();
        store_b
            .create(
                "events",
                None,
                serde_json::json!({ "title": "Potluck" }),
                &su.path,
            )
            .unwrap();

        tokio::time::timeout(Duration::from_secs(2), changes_rx.changed())
            .await
            .expect("changes_rx should wake on peer write")
            .unwrap();
        assert!(*changes_rx.borrow() >= 1);

        tokio::time::timeout(Duration::from_secs(2), schema_rx.changed())
            .await
            .expect("schema_rx should wake on peer schema update")
            .unwrap();
        assert!(*schema_rx.borrow() >= 1);

        drop(hub_a);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }
}

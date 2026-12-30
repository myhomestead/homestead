//! HTTP endpoints for Workers, Lifecycle Hooks, and Durable Invocations (`docs/hooks-and-actions.md`).
//!
//! Management routes (superuser-only, unconditionally blocked for `is_agent == true`):
//! - `GET/POST /v1/workers`, `GET/PATCH/DELETE /v1/workers/{id}`, `POST /v1/workers/{id}:rotateToken`
//! - `GET/POST /v1/hooks`, `GET/PATCH/DELETE /v1/hooks/{id}`
//! - `GET /v1/invocations`, `GET /v1/invocations/{id}`, `POST /v1/invocations/{id}:replay`
//!
//! Pull Worker protocol (`Authorization: Bearer hbw_...`):
//! - `POST /v1/workers/{id}:poll`
//! - `POST /v1/invocations/{id}:heartbeat`
//! - `POST /v1/invocations/{id}:complete`
//! - `POST /v1/invocations/{id}:fail`

use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use homestead_core::{
    CreateHookInput, CreateScheduleInput, CreateWorkerInput, Error, ExecutionMode, HookEvent,
    Invocation, InvocationStatus, ListInvocationsParams, Principal, UpdateHookInput,
    UpdateScheduleInput, UpdateWorkerInput, Worker,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{raw_token, require, Auth};
use crate::hooks_runtime::{mint_async_invocation_token, SyncCompletion};
use crate::{ok_json, parse_json, ApiError, ApiResult, AppState, Hub};

pub(crate) fn require_hook_admin(hub: &Hub, who: &Principal) -> Result<(), ApiError> {
    let actor = hub.store.actor_context(who)?;
    if actor.is_agent {
        return Err(ApiError(Error::PermissionDenied(
            "agents cannot manage workers, hooks, or actions".into(),
        )));
    }
    if !who.is_superuser() {
        return Err(ApiError(Error::PermissionDenied(
            "only superusers can manage workers, hooks, and actions".into(),
        )));
    }
    Ok(())
}

fn require_worker_auth(hub: &Hub, headers: &HeaderMap) -> Result<Worker, ApiError> {
    let token = raw_token(headers)
        .ok_or_else(|| ApiError(Error::Unauthenticated("missing worker bearer token".into())))?;
    hub.store.authenticate_worker(token).map_err(ApiError)
}

// ── Workers ─────────────────────────────────────────────────────────────────

pub async fn list_workers(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let mut workers = hub.store.list_workers()?;
    for w in &mut workers {
        if !w.disabled && hub.hooks.has_active_poller(&w.id) {
            w.online = true;
        }
    }
    ok_json(json!({ "results": workers }))
}

pub async fn create_worker(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = if body.is_empty() {
        json!({})
    } else {
        parse_json(&body)?
    };
    let input: CreateWorkerInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid worker body: {e}"))))?;
    let created = hub.store.create_worker(input)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "worker.create", &created.worker.path);
    ok_json(created)
}

pub async fn get_worker(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let mut w = hub.store.get_worker(&id)?;
    if !w.disabled && hub.hooks.has_active_poller(&w.id) {
        w.online = true;
    }
    ok_json(w)
}

pub async fn update_worker(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let patch: UpdateWorkerInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid worker update: {e}"))))?;
    let updated = hub.store.update_worker(&id, patch)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "worker.update", &updated.path);
    ok_json(updated)
}

pub async fn delete_worker(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    hub.store.delete_worker(&id)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "worker.delete", &format!("workers/{id}"));
    ok_json(json!({ "deleted": true }))
}

#[derive(Deserialize, Default)]
struct PollBody {
    #[serde(default)]
    wait_ms: Option<u64>,
    #[serde(default)]
    max_items: Option<usize>,
    #[serde(default)]
    lease_seconds: Option<i64>,
    #[serde(default)]
    metadata: Option<Value>,
}

/// Handles `POST /v1/workers/{id}:{method}` (`:poll` for Pull Workers, `:rotateToken` for superusers).
pub async fn worker_method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST /v1/workers/{id_method} needs a method, such as :poll or :rotateToken"
        ))));
    };
    match method {
        "rotateToken" => {
            let who = require(&hub, &headers)?;
            require_hook_admin(&hub, &who)?;
            let rotated = hub.store.rotate_worker_token(id)?;
            let _ = hub.store.log_auth(
                &who.path(),
                "worker.rotate_token",
                &rotated.worker.path,
            );
            ok_json(rotated)
        }
        "poll" => {
            let worker = require_worker_auth(&hub, &headers)?;
            if worker.id != id {
                return Err(ApiError(Error::PermissionDenied(format!(
                    "worker token for workers/{} cannot poll workers/{id}",
                    worker.id
                ))));
            }
            let req: PollBody = if body.is_empty() {
                PollBody::default()
            } else {
                serde_json::from_value(parse_json(&body)?)
                    .map_err(|e| ApiError(Error::invalid(format!("invalid poll body: {e}"))))?
            };
            if let Some(ref meta) = req.metadata {
                let _ = hub.store.touch_worker_heartbeat(&worker.id, Some(meta));
            }
            let max_items = req.max_items.unwrap_or(1).clamp(1, 16);
            let lease_seconds = req.lease_seconds.unwrap_or(30).clamp(5, 300);
            let wait_ms = req.wait_ms.unwrap_or(25_000).min(25_000);

            let _guard = hub.hooks.enter_poller(&worker.id);
            let notify = hub.hooks.worker_notify(&worker.id);
            let deadline = tokio::time::Instant::now() + Duration::from_millis(wait_ms);

            loop {
                // Register notification BEFORE checking SQLite so we never miss a wake-up.
                let notified = notify.notified();
                let leased =
                    hub.store
                        .lease_pull_invocations(&worker.id, max_items, lease_seconds)?;
                if !leased.is_empty() || wait_ms == 0 {
                    let envelopes = prepare_pull_envelopes(&hub, leased);
                    return ok_json(json!({ "invocations": envelopes }));
                }
                let now = tokio::time::Instant::now();
                if now >= deadline {
                    return ok_json(json!({ "invocations": [] }));
                }
                let remaining = deadline.saturating_duration_since(now);
                let _ = tokio::time::timeout(remaining, notified).await;
            }
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\" on workers"
        )))),
    }
}

fn prepare_pull_envelopes(hub: &Hub, leased: Vec<Invocation>) -> Vec<Value> {
    leased
        .into_iter()
        .map(|inv| {
            let mut env = inv.payload.clone();
            if let Some(obj) = env.as_object_mut() {
                obj.insert("invocation_id".into(), json!(inv.id));
                obj.insert("lease_token".into(), json!(inv.lease_token));
                obj.insert("attempt".into(), json!(inv.attempt));
                obj.insert("mode".into(), json!(inv.mode.as_str()));
                obj.insert("api_base_url".into(), json!(hub.local_origin()));
                if let Some(ref exp) = inv.lease_expire_time {
                    obj.insert("lease_expire_time".into(), json!(exp));
                }
                let tok = if inv.mode == ExecutionMode::Sync {
                    hub.hooks.take_sync_token(&inv.id)
                } else {
                    mint_async_invocation_token(hub, &inv).map(|(_, sec)| sec)
                };
                if let Some(t) = tok {
                    obj.insert("token".into(), json!(t));
                }
            }
            env
        })
        .collect()
}

// ── Hooks ───────────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct ListHooksQuery {
    collection: Option<String>,
    event: Option<String>,
}

pub async fn list_hooks(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListHooksQuery>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let event = q
        .event
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(HookEvent::parse)
        .transpose()?;
    let results = hub.store.list_hooks(q.collection.as_deref(), event)?;
    ok_json(json!({ "results": results }))
}

pub async fn create_hook(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let input: CreateHookInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid hook body: {e}"))))?;
    let hook = hub.store.create_hook(input)?;
    let _ = hub.store.log_auth(&who.path(), "hook.create", &hook.path);
    ok_json(hook)
}

pub async fn get_hook(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    ok_json(hub.store.get_hook(&id)?)
}

pub async fn update_hook(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let patch: UpdateHookInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid hook update: {e}"))))?;
    let hook = hub.store.update_hook(&id, patch)?;
    let _ = hub.store.log_auth(&who.path(), "hook.update", &hook.path);
    ok_json(hook)
}

pub async fn delete_hook(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    hub.store.delete_hook(&id)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "hook.delete", &format!("hooks/{id}"));
    ok_json(json!({ "deleted": true }))
}

// ── Invocations ─────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct ListInvocationsQuery {
    target_kind: Option<String>,
    target_id: Option<String>,
    worker_id: Option<String>,
    collection: Option<String>,
    status: Option<String>,
    limit: Option<i64>,
}

pub async fn list_invocations(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListInvocationsQuery>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let status = q
        .status
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(InvocationStatus::parse)
        .transpose()?;
    let results: Vec<Invocation> = hub
        .store
        .list_invocations(ListInvocationsParams {
            target_kind: q.target_kind,
            target_id: q.target_id,
            worker_id: q.worker_id,
            collection: q.collection,
            status,
            limit: q.limit,
        })?
        .into_iter()
        .map(Invocation::redacted_for_read)
        .collect();
    ok_json(json!({ "results": results }))
}

pub async fn get_invocation(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    ok_json(hub.store.get_invocation(&id)?.redacted_for_read())
}

#[derive(Deserialize, Default)]
struct HeartbeatBody {
    lease_token: String,
    #[serde(default)]
    extend_seconds: Option<i64>,
}

#[derive(Deserialize, Default)]
struct FailBody {
    #[serde(default)]
    lease_token: Option<String>,
    #[serde(default = "default_true")]
    retryable: bool,
    #[serde(default)]
    status: Option<u16>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    error: Option<Value>,
}

fn default_true() -> bool {
    true
}

/// Handles `POST /v1/invocations/{id}:{method}` (`:replay` for superusers; `:heartbeat`, `:complete`, `:fail` for Pull Workers).
pub async fn invocation_method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST /v1/invocations/{id_method} needs a method, such as :complete, :fail, :heartbeat, or :replay"
        ))));
    };
    match method {
        "replay" => {
            let who = require(&hub, &headers)?;
            require_hook_admin(&hub, &who)?;
            let inv = hub.store.replay_invocation(id)?;
            let _ = hub
                .store
                .log_auth(&who.path(), "invocation.replay", &inv.path);
            ok_json(inv)
        }
        "heartbeat" => {
            let worker = require_worker_auth(&hub, &headers)?;
            let existing = hub.store.get_invocation(id)?;
            if existing.worker_id.as_deref() != Some(worker.id.as_str()) {
                return Err(ApiError(Error::PermissionDenied(
                    "invocation does not belong to this worker".into(),
                )));
            }
            let req: HeartbeatBody = serde_json::from_value(parse_json(&body)?)
                .map_err(|e| ApiError(Error::invalid(format!("invalid heartbeat body: {e}"))))?;
            let updated = hub.store.heartbeat_invocation(
                id,
                &req.lease_token,
                req.extend_seconds.unwrap_or(30),
            )?;
            ok_json(updated)
        }
        "complete" => {
            let worker = require_worker_auth(&hub, &headers)?;
            let existing = hub.store.get_invocation(id)?;
            if existing.worker_id.as_deref() != Some(worker.id.as_str()) {
                return Err(ApiError(Error::PermissionDenied(
                    "invocation does not belong to this worker".into(),
                )));
            }
            let mut val = if body.is_empty() {
                json!({})
            } else {
                parse_json(&body)?
            };
            let lease_token = val
                .as_object_mut()
                .and_then(|o| o.remove("lease_token"))
                .and_then(|v| v.as_str().map(str::to_string))
                .or_else(|| {
                    headers
                        .get("x-homestead-lease-token")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string)
                });
            let result_val = if let Some(inner) = val.get("result").cloned() {
                inner
            } else {
                val
            };
            let updated = hub.store.complete_invocation(
                id,
                lease_token.as_deref(),
                result_val.clone(),
                None,
            )?;
            if updated.mode == ExecutionMode::Sync {
                hub.hooks
                    .resolve_sync_waiter(&updated.id, SyncCompletion::Completed(result_val));
            }
            ok_json(updated)
        }
        "fail" => {
            let worker = require_worker_auth(&hub, &headers)?;
            let existing = hub.store.get_invocation(id)?;
            if existing.worker_id.as_deref() != Some(worker.id.as_str()) {
                return Err(ApiError(Error::PermissionDenied(
                    "invocation does not belong to this worker".into(),
                )));
            }
            let req: FailBody = if body.is_empty() {
                FailBody::default()
            } else {
                serde_json::from_value(parse_json(&body)?)
                    .map_err(|e| ApiError(Error::invalid(format!("invalid fail body: {e}"))))?
            };
            let lease_token = req.lease_token.or_else(|| {
                headers
                    .get("x-homestead-lease-token")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            });
            let status = req.status.unwrap_or(500);
            let detail = req
                .detail
                .unwrap_or_else(|| "worker reported invocation failure".into());
            let err_val = req.error.unwrap_or_else(|| {
                json!({
                    "type": "about:blank",
                    "title": "Worker invocation failed",
                    "status": status,
                    "detail": detail,
                })
            });
            let updated = hub.store.fail_invocation(
                id,
                lease_token.as_deref(),
                req.retryable,
                err_val,
                None,
            )?;
            if updated.mode == ExecutionMode::Sync {
                hub.hooks
                    .resolve_sync_waiter(&updated.id, SyncCompletion::Failed { status, detail });
            }
            ok_json(updated)
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\" on invocations"
        )))),
    }
}

// ── Schedules ───────────────────────────────────────────────────────────────

pub async fn list_schedules(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let results = hub.store.list_schedules()?;
    ok_json(json!({ "results": results }))
}

pub async fn create_schedule(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let input: CreateScheduleInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid schedule body: {e}"))))?;
    let sched = hub.store.create_schedule(input)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "schedule.create", &sched.path);
    ok_json(sched)
}

pub async fn get_schedule(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    ok_json(hub.store.get_schedule(&id)?)
}

pub async fn update_schedule(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let patch: UpdateScheduleInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid schedule update: {e}"))))?;
    let sched = hub.store.update_schedule(&id, patch)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "schedule.update", &sched.path);
    ok_json(sched)
}

pub async fn delete_schedule(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    hub.store.delete_schedule(&id)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "schedule.delete", &format!("schedules/{id}"));
    ok_json(json!({ "deleted": true }))
}

/// Handles `POST /v1/schedules/{id}:trigger` (manually fires a schedule immediately).
pub async fn schedule_method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST /v1/schedules/{id_method} needs a method, such as :trigger"
        ))));
    };
    if method != "trigger" {
        return Err(ApiError(Error::NotFound(format!(
            "no method named \"{method}\" on schedules"
        ))));
    }
    let who = require(&hub, &headers)?;
    require_hook_admin(&hub, &who)?;
    let actor = hub.store.actor_context(&who)?;
    let inv = hub.store.trigger_schedule(id, &actor)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "schedule.trigger", &format!("schedules/{id}"));
    ok_json(inv)
}


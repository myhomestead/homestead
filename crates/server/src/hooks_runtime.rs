//! Runtime execution engine for Homestead Lifecycle Hooks (`before_*` / `after_*`)
//! and Custom Actions across Pull Workers and Direct HTTP transports.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use homestead_core::policy::{eval_policy_condition, PolicyEvalContext};
use homestead_core::{
    ActorContext, AiHandlerConfig, AiHandlerMode, BeforeHookDecision, CreateProposalInput, Error,
    FailurePolicy, HookEvent, Invocation, OutboxEventContext, Principal, ProposalChange, Result,
    Store, TokenMode, TransportKind, DEFAULT_MAX_TRIGGER_DEPTH,
};
use ring::hmac;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Notify};

use crate::ai::{AiContext, AiRequest, AiResponse, AiService};
use crate::Hub;

/// Result delivered by a Pull Worker `:complete` or `:fail` call to a waiting sync request.
#[derive(Debug)]
pub enum SyncCompletion {
    Completed(Value),
    Failed { status: u16, detail: String },
}

/// Internal error classification for sync dispatch so `before_*` hooks can apply `failure_policy`.
#[derive(Debug)]
pub enum SyncDispatchError {
    Unavailable(String),
    TimedOut(String),
    InvalidResponse(String),
    Core(Error),
}

/// Output of running all matching `before_*` hooks for a CRUD write.
#[derive(Debug, Clone)]
pub struct BeforeHooksOutcome {
    pub mutated: bool,
    pub next: Value,
    pub combined_patch: Option<Value>,
    pub require_proposal: Option<(Option<String>, String)>,
}

/// In-memory coordination state for Pull Workers, sync waiters, and async HTTP/AI delivery.
pub struct HookRuntime {
    worker_notifies: Mutex<HashMap<String, Arc<Notify>>>,
    active_pollers: Mutex<HashMap<String, usize>>,
    sync_waiters: Mutex<HashMap<String, oneshot::Sender<SyncCompletion>>>,
    sync_tokens: Mutex<HashMap<String, String>>,
    http_notify: Arc<Notify>,
    allow_local_http_urls: AtomicBool,
}

impl Default for HookRuntime {
    fn default() -> Self {
        Self::new(false)
    }
}

impl HookRuntime {
    pub fn new(allow_local_http_urls: bool) -> Self {
        let env_allow = std::env::var("HOMESTEAD_ALLOW_LOCAL_HOOK_URLS")
            .ok()
            .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"));
        Self {
            worker_notifies: Mutex::new(HashMap::new()),
            active_pollers: Mutex::new(HashMap::new()),
            sync_waiters: Mutex::new(HashMap::new()),
            sync_tokens: Mutex::new(HashMap::new()),
            http_notify: Arc::new(Notify::new()),
            allow_local_http_urls: AtomicBool::new(allow_local_http_urls || env_allow),
        }
    }

    pub fn set_allow_local_http_urls(&self, allow: bool) {
        self.allow_local_http_urls.store(allow, Ordering::Relaxed);
    }

    pub fn allow_local_http_urls(&self) -> bool {
        self.allow_local_http_urls.load(Ordering::Relaxed)
    }

    /// Returns (or creates) the wake-up `Notify` for `worker_id`.
    pub fn worker_notify(&self, worker_id: &str) -> Arc<Notify> {
        let mut map = self.worker_notifies.lock().expect("worker_notifies lock");
        map.entry(worker_id.to_string())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    /// Wakes a Pull Worker's active `:poll` waiter(s).
    pub fn wake_worker(&self, worker_id: &str) {
        let notify = self.worker_notify(worker_id);
        notify.notify_waiters();
    }

    /// Wakes the background async Direct HTTP & AI dispatcher.
    pub fn wake_http_dispatcher(&self) {
        self.http_notify.notify_one();
    }

    /// Wakes the right transport(s) after outbox invocations commit.
    pub fn notify_outbox(&self, invocations: &[Invocation]) {
        let mut wake_bg = false;
        for inv in invocations {
            match inv.transport {
                TransportKind::Pull => {
                    if let Some(ref wid) = inv.worker_id {
                        self.wake_worker(wid);
                    }
                }
                TransportKind::Http | TransportKind::Ai => {
                    wake_bg = true;
                }
            }
        }
        if wake_bg {
            self.wake_http_dispatcher();
        }
    }

    /// Registers an active `:poll` connection for `worker_id`; decrements automatically on drop.
    pub fn enter_poller(self: &Arc<Self>, worker_id: &str) -> PollerGuard {
        let mut map = self.active_pollers.lock().expect("active_pollers lock");
        *map.entry(worker_id.to_string()).or_insert(0) += 1;
        PollerGuard {
            runtime: Arc::clone(self),
            worker_id: worker_id.to_string(),
        }
    }

    pub fn has_active_poller(&self, worker_id: &str) -> bool {
        self.active_pollers
            .lock()
            .expect("active_pollers lock")
            .get(worker_id)
            .copied()
            .unwrap_or(0)
            > 0
    }

    pub fn is_worker_online(&self, store: &Store, worker_id: &str) -> bool {
        if self.has_active_poller(worker_id) {
            return true;
        }
        store
            .get_worker(worker_id)
            .map(|w| !w.disabled && w.online)
            .unwrap_or(false)
    }

    /// Takes an ephemeral invocation token stashed for a sync pull invocation (single-use).
    pub fn take_sync_token(&self, invocation_id: &str) -> Option<String> {
        self.sync_tokens
            .lock()
            .expect("sync_tokens lock")
            .remove(invocation_id)
    }

    /// Delivers a completion or failure to a waiting sync caller, if one is still listening.
    pub fn resolve_sync_waiter(&self, invocation_id: &str, completion: SyncCompletion) -> bool {
        let tx = self
            .sync_waiters
            .lock()
            .expect("sync_waiters lock")
            .remove(invocation_id);
        self.sync_tokens
            .lock()
            .expect("sync_tokens lock")
            .remove(invocation_id);
        match tx {
            Some(sender) => sender.send(completion).is_ok(),
            None => false,
        }
    }

    fn register_sync_waiter(
        &self,
        invocation_id: &str,
        ephemeral_token: Option<String>,
    ) -> oneshot::Receiver<SyncCompletion> {
        let (tx, rx) = oneshot::channel();
        self.sync_waiters
            .lock()
            .expect("sync_waiters lock")
            .insert(invocation_id.to_string(), tx);
        if let Some(tok) = ephemeral_token {
            self.sync_tokens
                .lock()
                .expect("sync_tokens lock")
                .insert(invocation_id.to_string(), tok);
        }
        rx
    }

    fn clear_sync_waiter(&self, invocation_id: &str) {
        self.sync_waiters
            .lock()
            .expect("sync_waiters lock")
            .remove(invocation_id);
        self.sync_tokens
            .lock()
            .expect("sync_tokens lock")
            .remove(invocation_id);
    }
}

/// RAII guard tracking an active Pull Worker `:poll` connection.
pub struct PollerGuard {
    runtime: Arc<HookRuntime>,
    worker_id: String,
}

impl Drop for PollerGuard {
    fn drop(&mut self) {
        let mut map = self
            .runtime
            .active_pollers
            .lock()
            .expect("active_pollers lock");
        if let Some(count) = map.get_mut(&self.worker_id) {
            if *count <= 1 {
                map.remove(&self.worker_id);
            } else {
                *count -= 1;
            }
        }
    }
}

/// Computes `t={unix_ts},v1={hex}` HMAC-SHA256 signature header value.
pub fn sign_hmac_sha256(secret: &str, timestamp: i64, body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let mut ctx = hmac::Context::with_key(&key);
    ctx.update(timestamp.to_string().as_bytes());
    ctx.update(b".");
    ctx.update(body);
    let tag = ctx.sign();
    let hex: String = tag.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    format!("t={timestamp},v1={hex}")
}

/// SSRF guard for Direct HTTP hook/action endpoints.
pub fn validate_hook_http_url(raw: &str, allow_local: bool) -> Result<url::Url> {
    let parsed = url::Url::parse(raw)
        .map_err(|e| Error::invalid(format!("invalid http_url \"{raw}\": {e}")))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| Error::invalid("http_url must include a host"))?
        .to_ascii_lowercase();

    // Always block cloud metadata hostnames and link-local IP ranges.
    if host == "metadata.google.internal" || host == "metadata" {
        return Err(Error::PermissionDenied(
            "hook http_url may not target cloud metadata endpoints".into(),
        ));
    }
    let trimmed_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = trimmed_host.parse::<IpAddr>() {
        let blocked_ip = match ip {
            IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified() || v4.is_multicast(),
            IpAddr::V6(v6) => {
                v6.is_unspecified()
                    || v6.is_multicast()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        };
        if blocked_ip {
            return Err(Error::PermissionDenied(format!(
                "hook http_url target IP {ip} is blocked"
            )));
        }
        let is_loopback = ip.is_loopback();
        if parsed.scheme() == "http" && !(allow_local && is_loopback) {
            return Err(Error::PermissionDenied(
                "http:// hook URLs are only permitted for localhost when local hook URLs are enabled; use https://"
                    .into(),
            ));
        }
    } else if parsed.scheme() == "http" {
        let is_localhost = trimmed_host == "localhost" || trimmed_host.ends_with(".localhost");
        if !(allow_local && is_localhost) {
            return Err(Error::PermissionDenied(
                "http:// hook URLs are only permitted for localhost when local hook URLs are enabled; use https://"
                    .into(),
            ));
        }
    } else if parsed.scheme() != "https" {
        return Err(Error::invalid("http_url scheme must be https or http"));
    }
    Ok(parsed)
}

fn unix_timestamp_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Sends a single signed HTTP POST invocation to a Direct HTTP target.
#[allow(clippy::too_many_arguments)]
async fn send_http_invocation(
    url: String,
    invocation_id: String,
    attempt: i64,
    headers: BTreeMap<String, String>,
    signing_secret: Option<String>,
    body_val: Value,
    timeout_ms: i64,
    allow_local: bool,
) -> std::result::Result<(u16, String), SyncDispatchError> {
    validate_hook_http_url(&url, allow_local).map_err(SyncDispatchError::Core)?;
    let body_bytes = serde_json::to_vec(&body_val)
        .map_err(|e| SyncDispatchError::Core(Error::Internal(e.to_string())))?;
    let ts = unix_timestamp_secs();
    let sig = signing_secret.map(|s| sign_hmac_sha256(&s, ts, &body_bytes));
    let timeout = Duration::from_millis(timeout_ms.clamp(100, 300_000) as u64);

    let res = tokio::task::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let mut req = agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("X-Homestead-Invocation-Id", &invocation_id)
            .set("X-Homestead-Delivery-Attempt", &attempt.to_string())
            .set("X-Homestead-Timestamp", &ts.to_string());
        if let Some(ref s) = sig {
            req = req.set("X-Homestead-Signature", s);
        }
        for (k, v) in &headers {
            if !k.eq_ignore_ascii_case("content-type")
                && !k.to_ascii_lowercase().starts_with("x-homestead-")
            {
                req = req.set(k, v);
            }
        }
        match req.send_bytes(&body_bytes) {
            Ok(resp) => {
                let status = resp.status();
                let text = resp.into_string().unwrap_or_default();
                Ok((status, text))
            }
            Err(ureq::Error::Status(status, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                Ok((status, text))
            }
            Err(ureq::Error::Transport(t)) => {
                let msg = t.to_string();
                if msg.to_ascii_lowercase().contains("timed out")
                    || msg.to_ascii_lowercase().contains("timeout")
                {
                    Err(SyncDispatchError::TimedOut(format!(
                        "HTTP hook timed out after {timeout_ms}ms"
                    )))
                } else {
                    Err(SyncDispatchError::Unavailable(format!(
                        "HTTP hook request failed: {msg}"
                    )))
                }
            }
        }
    })
    .await
    .map_err(|e| SyncDispatchError::Unavailable(format!("HTTP hook task failed: {e}")))?;

    res
}

/// Dispatches a synchronous invocation (used by both `before_*` hooks and sync Custom Actions).
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_sync_invocation(
    hub: &Hub,
    kind: &str,
    target_kind: &str,
    target_id: &str,
    origin_target_path: &str,
    transport: TransportKind,
    worker_id: Option<&str>,
    http_url: Option<&str>,
    http_headers: &BTreeMap<String, String>,
    timeout_ms: i64,
    token_mode: TokenMode,
    token_scopes: &[String],
    caller: &Principal,
    actor: &ActorContext,
    collection: Option<&str>,
    record_id: Option<&str>,
    mut payload: Value,
) -> std::result::Result<Value, SyncDispatchError> {
    let started = Instant::now();
    let ttl_secs = (timeout_ms / 1000).max(5) + 30;
    let deadline_time = homestead_core::timefmt::after((timeout_ms / 1000).max(1));

    if let Some(obj) = payload.as_object_mut() {
        obj.insert("deadline_time".into(), json!(deadline_time));
        obj.insert("api_base_url".into(), json!(hub.local_origin()));
        obj.insert("attempt".into(), json!(1));
    }

    // Mint optional short-lived invocation token (never stored in SQLite payload_json).
    let minted = hub
        .store
        .issue_invocation_token(
            token_mode,
            token_scopes,
            caller,
            actor,
            origin_target_path,
            ttl_secs,
        )
        .map_err(SyncDispatchError::Core)?;
    let token_id = minted.as_ref().map(|(tid, _)| tid.clone());
    let token_secret = minted.as_ref().map(|(_, sec)| sec.clone());

    let result = match transport {
        TransportKind::Pull => {
            let wid = worker_id.ok_or_else(|| {
                SyncDispatchError::Unavailable("missing worker_id for pull transport".into())
            })?;
            if !hub.hooks.is_worker_online(&hub.store, wid) {
                Err(SyncDispatchError::Unavailable(format!(
                    "worker workers/{wid} is offline for {origin_target_path}"
                )))
            } else {
                let inv = hub
                    .store
                    .create_sync_invocation(
                        kind,
                        target_kind,
                        target_id,
                        TransportKind::Pull,
                        Some(wid),
                        collection,
                        record_id,
                        actor,
                        payload,
                    )
                    .map_err(SyncDispatchError::Core)?;
                let rx = hub.hooks.register_sync_waiter(&inv.id, token_secret);
                hub.hooks.wake_worker(wid);
                let dur = Duration::from_millis(timeout_ms.clamp(100, 300_000) as u64);
                match tokio::time::timeout(dur, rx).await {
                    Ok(Ok(SyncCompletion::Completed(val))) => Ok(val),
                    Ok(Ok(SyncCompletion::Failed { detail, .. })) => {
                        Err(SyncDispatchError::Unavailable(detail))
                    }
                    Ok(Err(_)) => Err(SyncDispatchError::Unavailable(format!(
                        "{origin_target_path} waiter closed unexpectedly"
                    ))),
                    Err(_) => {
                        hub.hooks.clear_sync_waiter(&inv.id);
                        let elapsed = started.elapsed().as_millis() as i64;
                        let msg = format!("{origin_target_path} timed out after {timeout_ms}ms");
                        let _ = hub.store.timeout_invocation(&inv.id, &msg, elapsed);
                        Err(SyncDispatchError::TimedOut(msg))
                    }
                }
            }
        }
        TransportKind::Http => {
            let url = http_url
                .ok_or_else(|| {
                    SyncDispatchError::Unavailable("missing http_url for http transport".into())
                })?
                .to_string();
            let secret = hub
                .store
                .hook_signing_secret(target_kind, target_id)
                .map_err(SyncDispatchError::Core)?;
            let inv = hub
                .store
                .create_sync_invocation(
                    kind,
                    target_kind,
                    target_id,
                    TransportKind::Http,
                    None,
                    collection,
                    record_id,
                    actor,
                    payload.clone(),
                )
                .map_err(SyncDispatchError::Core)?;
            let mut wire_body = inv.payload.clone();
            if let Some(obj) = wire_body.as_object_mut() {
                if let Some(tok) = token_secret {
                    obj.insert("token".into(), json!(tok));
                }
            }
            match send_http_invocation(
                url,
                inv.id.clone(),
                1,
                http_headers.clone(),
                secret,
                wire_body,
                timeout_ms,
                hub.hooks.allow_local_http_urls(),
            )
            .await
            {
                Ok((status, body_text)) => {
                    let elapsed = started.elapsed().as_millis() as i64;
                    let parsed: Option<Value> = if body_text.trim().is_empty() {
                        Some(json!({}))
                    } else {
                        serde_json::from_str(&body_text).ok()
                    };
                    if (200..300).contains(&status) {
                        match parsed {
                            Some(val) => {
                                let _ = hub.store.complete_invocation(
                                    &inv.id,
                                    None,
                                    val.clone(),
                                    Some(elapsed),
                                );
                                Ok(val)
                            }
                            None => {
                                let msg = format!(
                                    "{origin_target_path} returned non-JSON response body"
                                );
                                let _ = hub.store.fail_invocation(
                                    &inv.id,
                                    None,
                                    false,
                                    json!({"status": 502, "detail": msg}),
                                    Some(elapsed),
                                );
                                Err(SyncDispatchError::InvalidResponse(msg))
                            }
                        }
                    } else if (400..500).contains(&status)
                        && parsed
                            .as_ref()
                            .and_then(|v| v.get("decision").and_then(Value::as_str))
                            == Some("reject")
                    {
                        let val = parsed.unwrap();
                        let _ = hub
                            .store
                            .complete_invocation(&inv.id, None, val.clone(), Some(elapsed));
                        Ok(val)
                    } else {
                        let msg = format!(
                            "{origin_target_path} returned HTTP {status}: {}",
                            body_text.chars().take(300).collect::<String>()
                        );
                        let _ = hub.store.fail_invocation(
                            &inv.id,
                            None,
                            false,
                            json!({"status": status, "detail": msg}),
                            Some(elapsed),
                        );
                        Err(SyncDispatchError::Unavailable(msg))
                    }
                }
                Err(SyncDispatchError::TimedOut(msg)) => {
                    let elapsed = started.elapsed().as_millis() as i64;
                    let _ = hub.store.timeout_invocation(&inv.id, &msg, elapsed);
                    Err(SyncDispatchError::TimedOut(msg))
                }
                Err(SyncDispatchError::Unavailable(msg)) => {
                    let elapsed = started.elapsed().as_millis() as i64;
                    let _ = hub.store.fail_invocation(
                        &inv.id,
                        None,
                        false,
                        json!({"status": 503, "detail": msg}),
                        Some(elapsed),
                    );
                    Err(SyncDispatchError::Unavailable(msg))
                }
                Err(other) => Err(other),
            }
        }
        TransportKind::Ai => {
            let (ai_cfg, fallback_schema) = if target_kind == "hook" {
                let h = hub.store.get_hook(target_id).map_err(SyncDispatchError::Core)?;
                (
                    h.ai_config.ok_or_else(|| {
                        SyncDispatchError::Unavailable(format!("{origin_target_path} missing ai_config"))
                    })?,
                    None,
                )
            } else {
                let a = hub.store.get_action(target_id).map_err(SyncDispatchError::Core)?;
                let fallback = a
                    .output_schema
                    .as_object()
                    .filter(|o| o.contains_key("properties") || o.contains_key("required"))
                    .map(|_| a.output_schema.clone());
                (
                    a.ai_config.ok_or_else(|| {
                        SyncDispatchError::Unavailable(format!("{origin_target_path} missing ai_config"))
                    })?,
                    fallback,
                )
            };
            let inv = hub
                .store
                .create_sync_invocation(
                    kind,
                    target_kind,
                    target_id,
                    TransportKind::Ai,
                    None,
                    collection,
                    record_id,
                    actor,
                    payload.clone(),
                )
                .map_err(SyncDispatchError::Core)?;
            match execute_ai_handler(
                hub,
                origin_target_path,
                &ai_cfg,
                fallback_schema.as_ref(),
                &inv.payload,
                timeout_ms,
            )
            .await
            {
                Ok(resp) => {
                    let elapsed = started.elapsed().as_millis() as i64;
                    let val = if target_kind == "hook" && kind.starts_with("before_") {
                        ai_response_to_before_hook_value(&ai_cfg, &inv.payload, &resp)
                    } else {
                        let out = resp.data.clone().unwrap_or_else(|| {
                            json!({
                                "text": resp.text,
                                "tier": resp.tier,
                                "provider_kind": resp.provider_kind,
                            })
                        });
                        json!({
                            "output": out,
                            "tier": resp.tier,
                            "provider_kind": resp.provider_kind,
                            "usage": resp.usage,
                        })
                    };
                    let _ = hub.store.complete_invocation(&inv.id, None, val.clone(), Some(elapsed));
                    Ok(val)
                }
                Err(err) => {
                    let elapsed = started.elapsed().as_millis() as i64;
                    let msg = match &err {
                        SyncDispatchError::Unavailable(m)
                        | SyncDispatchError::TimedOut(m)
                        | SyncDispatchError::InvalidResponse(m) => m.clone(),
                        SyncDispatchError::Core(e) => e.to_string(),
                    };
                    let _ = hub.store.fail_invocation(
                        &inv.id,
                        None,
                        false,
                        json!({"status": 502, "detail": msg}),
                        Some(elapsed),
                    );
                    Err(err)
                }
            }
        }
    };

    if let Some(tid) = token_id {
        let _ = hub.store.revoke_token_by_id(&tid);
    }

    result
}

/// Runs all matching synchronous `before_*` hooks for a CRUD write in `(priority ASC, id ASC)` order.
#[allow(clippy::too_many_arguments)]
pub async fn run_before_hooks(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    event: HookEvent,
    record_id: Option<&str>,
    before_snapshot: Option<&Value>,
    initial_next: Value,
    changed_fields: &[String],
) -> Result<BeforeHooksOutcome> {
    run_before_hooks_inner(
        hub,
        who,
        actor,
        collection,
        event,
        record_id,
        before_snapshot,
        initial_next,
        changed_fields,
        false,
    )
    .await
}

/// Runs only matching `before_*` hooks configured with `recheck_on_approval: true`
/// immediately before committing an approved proposal.
#[allow(clippy::too_many_arguments)]
pub async fn run_approval_recheck_hooks(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    event: HookEvent,
    record_id: Option<&str>,
    before_snapshot: Option<&Value>,
    initial_next: Value,
    changed_fields: &[String],
) -> Result<BeforeHooksOutcome> {
    run_before_hooks_inner(
        hub,
        who,
        actor,
        collection,
        event,
        record_id,
        before_snapshot,
        initial_next,
        changed_fields,
        true,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_before_hooks_inner(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    event: HookEvent,
    record_id: Option<&str>,
    before_snapshot: Option<&Value>,
    initial_next: Value,
    changed_fields: &[String],
    recheck_only: bool,
) -> Result<BeforeHooksOutcome> {
    let local_hooks = if recheck_only {
        Vec::new()
    } else {
        hub.extensions.matching_before_hooks(collection, event)
    };
    let mut hooks =
        hub.store
            .matching_before_hooks(collection, event, actor.origin_hook.as_deref())?;
    if recheck_only {
        hooks.retain(|h| h.recheck_on_approval);
    }
    if local_hooks.is_empty() && hooks.is_empty() {
        return Ok(BeforeHooksOutcome {
            mutated: false,
            next: initial_next,
            combined_patch: None,
            require_proposal: None,
        });
    }

    if actor.trigger_depth >= DEFAULT_MAX_TRIGGER_DEPTH {
        return Err(Error::Problem {
            status: 422,
            title: "Trigger recursion limit exceeded".into(),
            detail: format!(
                "hook trigger depth limit ({DEFAULT_MAX_TRIGGER_DEPTH}) exceeded on {collection}"
            ),
            field_errors: None,
        });
    }

    let mut current_next = initial_next;
    let mut combined_patch: Option<Value> = None;
    let mut mutated = false;
    let mut require_proposal: Option<(Option<String>, String)> = None;
    let actor_json = actor.to_cel_value();

    // 1. Run in-process library `LocalBeforeHook`s first.
    if !local_hooks.is_empty() {
        if let Some(shared_hub) = hub.shared_arc() {
            let hb = crate::library::HomesteadHandle { hub: shared_hub };
            for lh in local_hooks {
                let ctx = crate::library::LocalHookContext {
                    collection: collection.to_string(),
                    event,
                    record_id: record_id.map(str::to_string),
                    actor: actor.clone(),
                    before: before_snapshot.cloned(),
                    next: current_next.clone(),
                    changed_fields: changed_fields.to_vec(),
                };
                let decision = lh.handler.handle(hb.clone(), ctx).await?;
                match decision {
                    BeforeHookDecision::Allow => {}
                    BeforeHookDecision::Mutate { patch } => {
                        if !patch.is_object() {
                            return Err(Error::Problem {
                                status: 500,
                                title: "Invalid hook mutation".into(),
                                detail: format!("local hook {} mutate patch must be a JSON object", lh.id),
                                field_errors: None,
                            });
                        }
                        homestead_core::merge::apply(&mut current_next, &patch);
                        match &mut combined_patch {
                            Some(existing) => homestead_core::merge::apply(existing, &patch),
                            None => combined_patch = Some(patch),
                        }
                        mutated = true;
                    }
                    BeforeHookDecision::Reject {
                        status,
                        title,
                        detail,
                        field_errors,
                    } => {
                        let code = if (400..600).contains(&status) { status } else { 422 };
                        return Err(Error::Problem {
                            status: code,
                            title: title.unwrap_or_else(|| "Rejected by hook".into()),
                            detail,
                            field_errors,
                        });
                    }
                    BeforeHookDecision::RequireProposal {
                        title,
                        reason,
                        patch,
                    } => {
                        if let Some(p) = patch {
                            if !p.is_object() {
                                return Err(Error::Problem {
                                    status: 500,
                                    title: "Invalid hook mutation".into(),
                                    detail: format!("local hook {} patch must be a JSON object", lh.id),
                                    field_errors: None,
                                });
                            }
                            homestead_core::merge::apply(&mut current_next, &p);
                            match &mut combined_patch {
                                Some(existing) => homestead_core::merge::apply(existing, &p),
                                None => combined_patch = Some(p),
                            }
                            mutated = true;
                        }
                        if require_proposal.is_none() {
                            require_proposal = Some((title, reason));
                        }
                    }
                }
            }
        }
    }

    for hook in hooks {
        if let Some(ref cel) = hook.filter_cel {
            let eval_ctx = PolicyEvalContext {
                actor,
                record: before_snapshot,
                next: Some(&current_next),
                input: Some(&current_next),
                changed_fields,
                ref_resolver: None,
                grant_checker: None,
            };
            if !eval_policy_condition(cel, &eval_ctx).unwrap_or(false) {
                continue;
            }
        }

        let hook_path = format!("hooks/{}", hook.id);
        let mut payload = json!({
            "kind": event.as_str(),
            "hook": hook_path,
            "collection": collection,
            "record_id": record_id,
            "actor": actor_json,
            "before": before_snapshot,
            "next": current_next,
            "changed_fields": changed_fields,
            "trigger_depth": actor.trigger_depth,
            "origin_hook": actor.origin_hook,
            "approval_recheck": recheck_only,
        });
        if let Some(parent) = before_snapshot
            .and_then(|v| v.get("parent"))
            .or_else(|| current_next.get("parent"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            payload["parent"] = Value::String(parent.to_string());
        }
        if let Some(path) = before_snapshot
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            payload["path"] = Value::String(path.to_string());
        }

        let dispatch_res = dispatch_sync_invocation(
            hub,
            event.as_str(),
            "hook",
            &hook.id,
            &hook_path,
            hook.transport,
            hook.worker_id.as_deref(),
            hook.http_url.as_deref(),
            &hook.http_headers,
            hook.timeout_ms,
            hook.token_mode,
            &hook.token_scopes,
            who,
            actor,
            Some(collection),
            record_id,
            payload,
        )
        .await;

        let raw_val = match dispatch_res {
            Ok(v) => v,
            Err(SyncDispatchError::Core(e)) => return Err(e),
            Err(err) => match hook.failure_policy {
                FailurePolicy::FailOpen => continue,
                FailurePolicy::FailClosed => {
                    let (status, title, detail) = match err {
                        SyncDispatchError::TimedOut(d) => (504, "Hook timed out".to_string(), d),
                        SyncDispatchError::Unavailable(d) => {
                            (503, "Hook unavailable".to_string(), d)
                        }
                        SyncDispatchError::InvalidResponse(d) => {
                            (502, "Invalid hook response".to_string(), d)
                        }
                        SyncDispatchError::Core(e) => {
                            (500, "Hook error".to_string(), e.to_string())
                        }
                    };
                    return Err(Error::Problem {
                        status,
                        title,
                        detail,
                        field_errors: None,
                    });
                }
            },
        };

        // Empty JSON object `{}` defaults to `allow` for ergonomics.
        let decision: BeforeHookDecision = if raw_val
            .as_object()
            .is_some_and(|o| o.is_empty())
        {
            BeforeHookDecision::Allow
        } else {
            match serde_json::from_value(raw_val) {
                Ok(d) => d,
                Err(e) => match hook.failure_policy {
                    FailurePolicy::FailOpen => continue,
                    FailurePolicy::FailClosed => {
                        return Err(Error::Problem {
                            status: 502,
                            title: "Invalid hook decision".into(),
                            detail: format!(
                                "{hook_path} returned an invalid decision payload: {e}"
                            ),
                            field_errors: None,
                        });
                    }
                },
            }
        };

        match decision {
            BeforeHookDecision::Allow => {}
            BeforeHookDecision::Mutate { patch } => {
                if !patch.is_object() {
                    return Err(Error::Problem {
                        status: 502,
                        title: "Invalid hook mutation".into(),
                        detail: format!("{hook_path} mutate patch must be a JSON object"),
                        field_errors: None,
                    });
                }
                homestead_core::merge::apply(&mut current_next, &patch);
                match &mut combined_patch {
                    Some(existing) => homestead_core::merge::apply(existing, &patch),
                    None => combined_patch = Some(patch),
                }
                mutated = true;
            }
            BeforeHookDecision::Reject {
                status,
                title,
                detail,
                field_errors,
            } => {
                let code = if (400..600).contains(&status) {
                    status
                } else {
                    422
                };
                return Err(Error::Problem {
                    status: code,
                    title: title.unwrap_or_else(|| "Rejected by hook".into()),
                    detail,
                    field_errors,
                });
            }
            BeforeHookDecision::RequireProposal {
                title,
                reason,
                patch,
            } => {
                if recheck_only {
                    return Err(Error::Problem {
                        status: 422,
                        title: "Approval recheck cannot re-escalate".into(),
                        detail: format!(
                            "{hook_path} requested a proposal during approval recheck: {reason}"
                        ),
                        field_errors: None,
                    });
                }
                if let Some(p) = patch {
                    if !p.is_object() {
                        return Err(Error::Problem {
                            status: 502,
                            title: "Invalid hook mutation".into(),
                            detail: format!("{hook_path} patch must be a JSON object"),
                            field_errors: None,
                        });
                    }
                    homestead_core::merge::apply(&mut current_next, &p);
                    match &mut combined_patch {
                        Some(existing) => homestead_core::merge::apply(existing, &p),
                        None => combined_patch = Some(p),
                    }
                    mutated = true;
                }
                if require_proposal.is_none() {
                    require_proposal = Some((title, reason));
                }
            }
        }
    }

    Ok(BeforeHooksOutcome {
        mutated,
        next: current_next,
        combined_patch,
        require_proposal,
    })
}

/// Mints an ephemeral `hbi_` token for an async invocation (used by Pull `:poll`, async HTTP, and schedules).
pub fn mint_async_invocation_token(hub: &Hub, inv: &Invocation) -> Option<(String, String)> {
    let (token_mode, scopes, timeout_ms, target_path) = match inv.target_kind.as_str() {
        "hook" => {
            let h = hub.store.get_hook(&inv.target_id).ok()?;
            (h.token_mode, h.token_scopes, h.timeout_ms, h.path)
        }
        "action" => {
            let a = hub.store.get_action(&inv.target_id).ok()?;
            (a.token_mode, a.token_scopes, a.timeout_ms, a.path)
        }
        "schedule" => {
            let s = hub.store.get_schedule(&inv.target_id).ok()?;
            (s.token_mode, s.token_scopes, s.timeout_ms, s.path)
        }
        _ => return None,
    };

    if token_mode == TokenMode::None {
        return None;
    }

    // For async invocations, mint a scoped least-privilege token carrying the origin & depth+1.
    let effective_scopes = if scopes.is_empty() && token_mode == TokenMode::DelegatedActor {
        vec!["*:write".into(), "blobs:write".into(), "schema:read".into()]
    } else {
        scopes
    };
    let synthetic_principal = Principal::App {
        id: format!("async-{}", inv.target_id),
        scopes: effective_scopes.clone(),
        extensions: Vec::new(),
        user: None,
        granted: Vec::new(),
        cel_constraint: None,
    };
    let synthetic_actor = ActorContext::from_principal(&synthetic_principal, false)
        .with_hook_meta(inv.origin_hook.clone(), inv.trigger_depth);
    let ttl_secs = (timeout_ms / 1000).max(30) + 60;
    hub.store
        .issue_invocation_token(
            TokenMode::Scoped,
            &effective_scopes,
            &synthetic_principal,
            &synthetic_actor,
            &target_path,
            ttl_secs,
        )
        .ok()
        .flatten()
}

/// Starts the background outbox dispatcher (expired lease reaper + cron scheduler + async HTTP & AI runners).
pub fn start(hub: Arc<Hub>) {
    let weak = Arc::downgrade(&hub);
    let http_notify = hub.hooks.http_notify.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = http_notify.notified() => {}
            }
            let Some(hub) = weak.upgrade() else {
                break;
            };
            let _ = hub.store.reclaim_expired_leases();
            let _ = hub.store.claim_due_schedules(8);

            if let Ok(leased_http) = hub.store.lease_due_http_invocations(8, 60) {
                for inv in leased_http {
                    let hub_clone = Arc::clone(&hub);
                    tokio::spawn(async move {
                        deliver_async_http_invocation(hub_clone, inv).await;
                    });
                }
            }
            if let Ok(leased_ai) = hub.store.lease_due_ai_invocations(4, 90) {
                for inv in leased_ai {
                    let hub_clone = Arc::clone(&hub);
                    tokio::spawn(async move {
                        deliver_async_ai_invocation(hub_clone, inv).await;
                    });
                }
            }
        }
    });

    // Periodic retention sweep for completed invocations so the invocations table
    // stays bounded. Configurable via HOMESTEAD_INVOCATION_RETENTION_DAYS (default 14; 0 disables).
    let retention_secs: i64 = std::env::var("HOMESTEAD_INVOCATION_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|days| days.saturating_mul(24 * 60 * 60))
        .unwrap_or(homestead_core::DEFAULT_INVOCATION_RETENTION_SECS);
    if retention_secs > 0 {
        let weak_prune = Arc::downgrade(&hub);
        tokio::spawn(async move {
            let start_at = tokio::time::Instant::now() + Duration::from_secs(60);
            let mut tick = tokio::time::interval_at(start_at, Duration::from_secs(3600));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tick.tick().await;
                let Some(hub) = weak_prune.upgrade() else {
                    break;
                };
                let mut total_pruned = 0usize;
                for _ in 0..10 {
                    match hub.store.prune_completed_invocations(
                        retention_secs,
                        homestead_core::DEFAULT_INVOCATION_PRUNE_BATCH,
                    ) {
                        Ok(n) => {
                            total_pruned += n;
                            if n < homestead_core::DEFAULT_INVOCATION_PRUNE_BATCH {
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                        Err(e) => {
                            eprintln!("invocation retention prune failed: {e}");
                            break;
                        }
                    }
                }
                if total_pruned > 0 {
                    eprintln!("pruned {total_pruned} expired completed invocation(s) (retention_secs={retention_secs})");
                }
            }
        });
    }
}

// ── Declarative `transport: "ai"` Execution Helpers ─────────────────────────

fn lookup_json_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for seg in path.split('.') {
        let s = seg.trim();
        if s.is_empty() {
            return None;
        }
        cur = match cur {
            Value::Object(map) => map.get(s)?,
            Value::Array(arr) => arr.get(s.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Renders `{{path.to.field}}` placeholders in an AI prompt template against `payload`.
pub fn render_ai_template(template: &str, payload: &Value) -> String {
    let mut out = String::with_capacity(template.len() + 64);
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str(&rest[open..]);
            return out;
        };
        let key = after_open[..close].trim();
        if let Some(val) = lookup_json_path(payload, key) {
            match val {
                Value::String(s) => out.push_str(s),
                Value::Null => {}
                Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
                Value::Number(n) => out.push_str(&n.to_string()),
                other => out.push_str(&other.to_string()),
            }
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);
    out
}

fn extract_blob_refs(blob_fields: &[String], payload: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let roots = [
        payload.get("next"),
        payload.get("record"),
        payload.get("input"),
        Some(payload),
    ];
    for field in blob_fields {
        let f = field.trim();
        if f.is_empty() {
            continue;
        }
        for root in roots.into_iter().flatten() {
            if let Some(v) = lookup_json_path(root, f) {
                match v {
                    Value::String(s) if s.starts_with("blobs/") => {
                        if !out.contains(s) {
                            out.push(s.clone());
                        }
                    }
                    Value::Array(arr) => {
                        for item in arr {
                            if let Some(s) = item.as_str().filter(|s| s.starts_with("blobs/")) {
                                if !out.iter().any(|x| x == s) {
                                    out.push(s.to_string());
                                }
                            }
                        }
                    }
                    _ => {}
                }
                break;
            }
        }
    }
    out
}

async fn execute_ai_handler(
    hub: &Hub,
    origin_target_path: &str,
    cfg: &AiHandlerConfig,
    fallback_schema: Option<&Value>,
    payload: &Value,
    timeout_ms: i64,
) -> std::result::Result<AiResponse, SyncDispatchError> {
    let rendered_prompt = render_ai_template(&cfg.prompt, payload);
    let rendered_system = cfg
        .system
        .as_deref()
        .map(|s| render_ai_template(s, payload));
    let blobs = extract_blob_refs(&cfg.blob_fields, payload);
    let schema = cfg
        .output_schema
        .clone()
        .or_else(|| fallback_schema.cloned());
    let req = AiRequest {
        prompt: rendered_prompt,
        system: rendered_system,
        tier: cfg.tier.clone(),
        schema,
        blobs,
        max_tokens: cfg.max_tokens,
        stream: false,
        ..AiRequest::default()
    };
    let timeout = Duration::from_millis(timeout_ms.clamp(100, 300_000) as u64);
    let hub_clone = hub.shared_arc().ok_or_else(|| {
        SyncDispatchError::Unavailable("hub unavailable for AI handler execution".into())
    })?;
    let actor_label = origin_target_path.to_string();

    tokio::task::spawn_blocking(move || {
        let synthetic_admin = Principal::Superuser {
            id: "ai-automation".into(),
            email: "ai-automation@homestead.local".into(),
        };
        let ctx = AiContext {
            principal: &synthetic_admin,
            actor_override: Some(&actor_label),
            enforce_app_policy: false,
            sandbox_stub: false,
            timeout: Some(timeout),
        };
        let prepared = AiService::prepare_for_hub(&hub_clone, &ctx, &req)
            .map_err(|e| SyncDispatchError::Unavailable(e.to_string()))?;
        prepared
            .execute(&hub_clone.store, None, None)
            .map_err(|e| SyncDispatchError::Unavailable(e.to_string()))
    })
    .await
    .map_err(|e| SyncDispatchError::Unavailable(format!("AI handler task failed: {e}")))?
}

fn ai_response_to_before_hook_value(
    cfg: &AiHandlerConfig,
    payload: &Value,
    resp: &AiResponse,
) -> Value {
    let parsed_obj = resp.data.as_ref().filter(|v| v.is_object()).cloned().or_else(|| {
        resp.text
            .as_deref()
            .and_then(|t| serde_json::from_str::<Value>(crate::ai::strip_code_fences(t)).ok())
            .filter(|v| v.is_object())
    });

    match cfg.mode {
        AiHandlerMode::Mutate => match parsed_obj {
            Some(patch) => json!({ "decision": "mutate", "patch": patch }),
            None => json!({ "decision": "allow" }),
        },
        AiHandlerMode::Propose => {
            let title = cfg
                .proposal_title
                .as_deref()
                .map(|t| render_ai_template(t, payload));
            let reason = cfg
                .proposal_reason
                .as_deref()
                .map(|r| render_ai_template(r, payload))
                .unwrap_or_else(|| "AI hook requested review".into());
            json!({
                "decision": "require_proposal",
                "title": title,
                "reason": reason,
                "patch": parsed_obj,
            })
        }
        AiHandlerMode::Output | AiHandlerMode::RecordCreate => {
            if let Some(obj) = parsed_obj {
                if obj.get("decision").and_then(Value::as_str).is_some() {
                    return obj;
                }
            }
            json!({ "decision": "allow" })
        }
    }
}

async fn deliver_async_ai_invocation(hub: Arc<Hub>, inv: Invocation) {
    let started = Instant::now();
    let lease_token = inv.lease_token.clone();
    let (ai_cfg, fallback_schema, timeout_ms, target_path) = match inv.target_kind.as_str() {
        "hook" => match hub.store.get_hook(&inv.target_id) {
            Ok(h) => (h.ai_config, None, h.timeout_ms, h.path),
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
        "schedule" => match hub.store.get_schedule(&inv.target_id) {
            Ok(s) => (s.ai_config, None, s.timeout_ms, s.path),
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
        _ => match hub.store.get_action(&inv.target_id) {
            Ok(a) => {
                let fallback = a
                    .output_schema
                    .as_object()
                    .filter(|o| o.contains_key("properties") || o.contains_key("required"))
                    .map(|_| a.output_schema.clone());
                (a.ai_config, fallback, a.timeout_ms, a.path)
            }
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
    };
    let Some(cfg) = ai_cfg else {
        let _ = hub.store.fail_invocation(
            &inv.id,
            lease_token.as_deref(),
            false,
            json!({"status": 500, "detail": "missing ai_config on target"}),
            None,
        );
        return;
    };

    let res = execute_ai_handler(
        &hub,
        &target_path,
        &cfg,
        fallback_schema.as_ref(),
        &inv.payload,
        timeout_ms,
    )
    .await;
    let elapsed = started.elapsed().as_millis() as i64;
    match res {
        Ok(resp) => {
            let mut result_val = json!({
                "output": resp.data.clone().unwrap_or_else(|| json!({ "text": resp.text })),
                "text": resp.text,
                "data": resp.data,
                "tier": resp.tier,
                "provider_kind": resp.provider_kind,
                "usage": resp.usage,
            });

            // Optional side-effect for async AI hooks & schedules: stage Proposal or create record.
            if let Some(ref target_coll) = cfg.target_collection {
                if let Some(body) = resp.data.as_ref().filter(|v| v.is_object()).cloned() {
                    let next_depth = inv.trigger_depth.saturating_add(1);
                    let synthetic_principal = Principal::Superuser {
                        id: "ai-automation".into(),
                        email: "ai-automation@homestead.local".into(),
                    };
                    let mut synthetic_actor =
                        ActorContext::from_principal(&synthetic_principal, false)
                            .with_hook_meta(Some(target_path.clone()), next_depth);
                    synthetic_actor.path = target_path.clone();

                    match cfg.mode {
                        AiHandlerMode::Propose => {
                            let title = cfg
                                .proposal_title
                                .as_deref()
                                .map(|t| render_ai_template(t, &inv.payload))
                                .unwrap_or_else(|| format!("AI proposal from {target_path}"));
                            let reason = cfg
                                .proposal_reason
                                .as_deref()
                                .map(|r| render_ai_template(r, &inv.payload))
                                .unwrap_or_else(|| format!("Generated by {target_path}"));
                            match hub.store.create_proposal(
                                &synthetic_principal,
                                &synthetic_actor,
                                CreateProposalInput {
                                    title,
                                    reason,
                                    policy_reason: format!("declarative AI handler {target_path}"),
                                    derived_from: inv
                                        .payload
                                        .get("path")
                                        .and_then(Value::as_str)
                                        .map(|p| vec![p.to_string()])
                                        .unwrap_or_default(),
                                    changes: vec![ProposalChange::RecordCreate {
                                        collection: target_coll.clone(),
                                        parent: None,
                                        id: None,
                                        body,
                                    }],
                                    approvers: Vec::new(),
                                    unwrap_single: true,
                                },
                            ) {
                                Ok((prop, op)) => {
                                    result_val["proposal"] = json!(prop.path);
                                    result_val["operation"] = json!(op.path);
                                }
                                Err(e) => {
                                    result_val["side_effect_error"] = json!(e.to_string());
                                }
                            }
                        }
                        AiHandlerMode::RecordCreate => {
                            let changed: Vec<String> = body
                                .as_object()
                                .map(|o| o.keys().cloned().collect())
                                .unwrap_or_default();
                            let outbox_ctx = OutboxEventContext::from_actor(synthetic_actor, changed);
                            match hub.store.create_as_with_outbox(
                                target_coll,
                                None,
                                body,
                                &target_path,
                                None,
                                Some(&outbox_ctx),
                            ) {
                                Ok((rec, _)) => {
                                    result_val["created_record"] = json!(rec.path());
                                }
                                Err(e) => {
                                    result_val["side_effect_error"] = json!(e.to_string());
                                }
                            }
                        }
                        AiHandlerMode::Output | AiHandlerMode::Mutate => {}
                    }
                }
            }

            let _ = hub.store.complete_invocation(
                &inv.id,
                lease_token.as_deref(),
                result_val,
                Some(elapsed),
            );
        }
        Err(err) => {
            let (retryable, detail) = match err {
                SyncDispatchError::TimedOut(m) => (true, m),
                SyncDispatchError::Unavailable(m) => (true, m),
                SyncDispatchError::InvalidResponse(m) => (false, m),
                SyncDispatchError::Core(e) => (false, e.to_string()),
            };
            let _ = hub.store.fail_invocation(
                &inv.id,
                lease_token.as_deref(),
                retryable,
                json!({
                    "type": "about:blank",
                    "title": "AI invocation failed",
                    "status": 502,
                    "detail": detail,
                }),
                Some(elapsed),
            );
        }
    }
}

async fn deliver_async_http_invocation(hub: Arc<Hub>, inv: Invocation) {
    let started = Instant::now();
    let lease_token = inv.lease_token.clone();
    let (http_url, headers, timeout_ms) = match inv.target_kind.as_str() {
        "hook" => match hub.store.get_hook(&inv.target_id) {
            Ok(h) => (h.http_url, h.http_headers, h.timeout_ms),
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
        "schedule" => match hub.store.get_schedule(&inv.target_id) {
            Ok(s) => (s.http_url, s.http_headers, s.timeout_ms),
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
        _ => match hub.store.get_action(&inv.target_id) {
            Ok(a) => (a.http_url, a.http_headers, a.timeout_ms),
            Err(e) => {
                let _ = hub.store.fail_invocation(
                    &inv.id,
                    lease_token.as_deref(),
                    false,
                    json!({"status": 404, "detail": e.to_string()}),
                    None,
                );
                return;
            }
        },
    };
    let Some(url) = http_url else {
        let _ = hub.store.fail_invocation(
            &inv.id,
            lease_token.as_deref(),
            false,
            json!({"status": 500, "detail": "missing http_url on target"}),
            None,
        );
        return;
    };
    let secret = hub
        .store
        .hook_signing_secret(&inv.target_kind, &inv.target_id)
        .ok()
        .flatten();
    let minted = mint_async_invocation_token(&hub, &inv);
    let token_id = minted.as_ref().map(|(tid, _)| tid.clone());

    let mut wire = inv.payload.clone();
    if let Some(obj) = wire.as_object_mut() {
        obj.insert("invocation_id".into(), json!(inv.id));
        obj.insert("attempt".into(), json!(inv.attempt));
        obj.insert("api_base_url".into(), json!(hub.local_origin()));
        if let Some((_, ref tok)) = minted {
            obj.insert("token".into(), json!(tok));
        }
    }

    let res = send_http_invocation(
        url,
        inv.id.clone(),
        inv.attempt,
        headers,
        secret,
        wire,
        timeout_ms,
        hub.hooks.allow_local_http_urls(),
    )
    .await;

    let elapsed = started.elapsed().as_millis() as i64;
    match res {
        Ok((status, body_text)) if (200..300).contains(&status) => {
            let val = if body_text.trim().is_empty() {
                json!({"status": "ok"})
            } else {
                serde_json::from_str(&body_text).unwrap_or_else(|_| json!({"raw": body_text}))
            };
            let _ = hub.store.complete_invocation(
                &inv.id,
                lease_token.as_deref(),
                val,
                Some(elapsed),
            );
        }
        Ok((status, body_text)) => {
            let retryable = status == 408 || status == 429 || status >= 500;
            let _ = hub.store.fail_invocation(
                &inv.id,
                lease_token.as_deref(),
                retryable,
                json!({
                    "type": "about:blank",
                    "title": "HTTP invocation failed",
                    "status": status,
                    "detail": body_text.chars().take(500).collect::<String>(),
                }),
                Some(elapsed),
            );
        }
        Err(SyncDispatchError::TimedOut(msg)) | Err(SyncDispatchError::Unavailable(msg)) => {
            let _ = hub.store.fail_invocation(
                &inv.id,
                lease_token.as_deref(),
                true,
                json!({"type": "about:blank", "title": "Delivery error", "status": 503, "detail": msg}),
                Some(elapsed),
            );
        }
        Err(SyncDispatchError::InvalidResponse(msg)) => {
            let _ = hub.store.fail_invocation(
                &inv.id,
                lease_token.as_deref(),
                false,
                json!({"type": "about:blank", "title": "Invalid response", "status": 502, "detail": msg}),
                Some(elapsed),
            );
        }
        Err(SyncDispatchError::Core(e)) => {
            let _ = hub.store.fail_invocation(
                &inv.id,
                lease_token.as_deref(),
                false,
                json!({"type": "about:blank", "title": "Dispatch error", "status": 400, "detail": e.to_string()}),
                Some(elapsed),
            );
        }
    }

    if let Some(tid) = token_id {
        let _ = hub.store.revoke_token_by_id(&tid);
    }
}

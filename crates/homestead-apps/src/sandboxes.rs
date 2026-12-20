//! Sandboxes: throwaway Homesteads with sample data, for building and
//! previewing apps without touching the family's real data.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | Create | `POST /v1/sandboxes` `{"copy_apps": true, "sample_data": true}` | admins, apps with `sandboxes:write` |
//! | List | `GET /v1/sandboxes` | same |
//! | Delete | `DELETE /v1/sandboxes/{id}` | same |
//! | Its API | `{hub}/sandboxes/{id}/v1/...` with the sandbox's own admin token | anyone holding it |
//! | Preview a page | `{scheme}://{app}--{id}.apps.{host}/...` | anyone holding the link |
//!
//! A sandbox is a full hub of its own, in memory: its own store, apps,
//! runtime and tokens. Nothing in it can reach the real Homestead. It lasts
//! two hours after its last use, and there are at most five at a time.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{header, HeaderValue, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use homestead_core::{ids, seed, Error, Principal, Store};
use serde_json::{json, Value};
use tower::ServiceExt;

use homebase_server::auth::Auth;
use homebase_server::{ok_json, parse_json, ApiError, ApiResult, AppState, Config, Hub};

const MAX_SANDBOXES: usize = 5;
const IDLE_LIMIT: Duration = Duration::from_secs(2 * 3600);

struct Sandbox {
    router: Router,
    hub: std::sync::Arc<Hub>,
    /// The sandbox admin's token, for tools that act inside it.
    token: String,
    creator: String,
    ai_mode: String,
    create_time: String,
    last_used: Instant,
}

#[derive(Default)]
pub struct Sandboxes {
    map: Mutex<HashMap<String, Sandbox>>,
}

impl Sandboxes {
    fn prune(map: &mut HashMap<String, Sandbox>) {
        map.retain(|_, s| s.last_used.elapsed() < IDLE_LIMIT);
    }

    /// The router and admin token of a sandbox `who` made (or any, for admins).
    pub fn open_for(&self, id: &str, who: &Principal) -> Result<(Router, String), ApiError> {
        let mut map = self.map.lock().expect("sandboxes lock");
        Self::prune(&mut map);
        match map.get_mut(id) {
            Some(s) if who.is_admin() || s.creator == who.path() => {
                s.last_used = Instant::now();
                Ok((s.router.clone(), s.token.clone()))
            }
            _ => Err(ApiError(Error::NotFound(format!(
                "sandboxes/{id} not found"
            )))),
        }
    }

    /// The sandbox's own hub, for tools that mint tokens inside it.
    pub fn hub_for(&self, id: &str, who: &Principal) -> Result<std::sync::Arc<Hub>, ApiError> {
        let mut map = self.map.lock().expect("sandboxes lock");
        Self::prune(&mut map);
        match map.get_mut(id) {
            Some(s) if who.is_admin() || s.creator == who.path() => {
                s.last_used = Instant::now();
                Ok(s.hub.clone())
            }
            _ => Err(ApiError(Error::NotFound(format!(
                "sandboxes/{id} not found"
            )))),
        }
    }

    fn router(&self, id: &str) -> Option<Router> {
        let mut map = self.map.lock().expect("sandboxes lock");
        Self::prune(&mut map);
        let s = map.get_mut(id)?;
        s.last_used = Instant::now();
        Some(s.router.clone())
    }
}

fn allowed(who: &Principal) -> Result<(), ApiError> {
    let ok = who.is_admin()
        || matches!(who, Principal::App { scopes, person: None, .. }
            if scopes.iter().any(|s| s == "sandboxes:write"));
    if ok {
        Ok(())
    } else {
        Err(ApiError(Error::PermissionDenied(
            "only admins and builder agents with sandboxes:write make sandboxes".into(),
        )))
    }
}

pub async fn create(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    let copy_apps = body
        .get("copy_apps")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let sample = body
        .get("sample_data")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ai_mode = match body.get("ai_mode") {
        None | Some(Value::Null) => "stub",
        Some(v) => v
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("ai_mode must be \"stub\" or \"live\"")))?,
    };
    ok_json(make(&hub, &who, copy_apps, sample, ai_mode)?)
}

/// Makes a sandbox for `who`. Shared by the API and the MCP tools.
pub fn make(
    hub: &std::sync::Arc<Hub>,
    who: &Principal,
    copy_apps: bool,
    sample: bool,
    ai_mode: &str,
) -> Result<Value, ApiError> {
    allowed(who)?;
    if !matches!(ai_mode, "stub" | "live") {
        return Err(ApiError(Error::invalid(format!(
            "ai_mode must be \"stub\" or \"live\" (got \"{ai_mode}\")"
        ))));
    }
    let state = crate::homestead_state(hub);
    {
        let mut map = state.sandboxes.map.lock().expect("sandboxes lock");
        Sandboxes::prune(&mut map);
        if map.len() >= MAX_SANDBOXES {
            return Err(ApiError(Error::ResourceExhausted(format!(
                "there are already {MAX_SANDBOXES} sandboxes; delete one first"
            ))));
        }
    }

    let id = ids::generate("sb");
    let store = Store::open_in_memory()?;
    let token = store.complete_setup("Sandbox", "sandbox-admin", "Sandbox admin")?;
    let session = store.start_session("people/sandbox-admin", Some("sandbox"))?;
    store.revoke_token(&token.token)?;
    let custom: Vec<_> = hub
        .store
        .collections()?
        .into_iter()
        .filter(|c| c.name != "people")
        .collect();
    if !custom.is_empty() {
        store.register_collections(&custom, "people/sandbox-admin")?;
    }
    let mut copied = Vec::new();
    if copy_apps {
        for app in hub
            .store
            .apps()?
            .into_iter()
            .filter(|a| a.version.is_some())
        {
            let files = hub.store.app_bundle(&app.id)?;
            store.install_app(&files, "people/sandbox-admin")?;
            let parent_policy = hub.store.app_ai_policy(&app.id)?;
            if !parent_policy.update_time.is_empty()
                || parent_policy.local_only
                || parent_policy.daily_call_limit.is_some()
                || parent_policy.daily_token_limit.is_some()
            {
                store.set_app_ai_policy(
                    &app.id,
                    Some(parent_policy.local_only),
                    Some(parent_policy.daily_call_limit),
                    Some(parent_policy.daily_token_limit),
                )?;
            }
            copied.push(app.path);
        }
    }
    let summary = if sample {
        Some(seed::seed_sample_data(&store, "people/sandbox-admin")?)
    } else {
        None
    };
    let child = Hub::new(
        store,
        Config {
            origin: format!("{}/sandboxes/{id}", hub.origin()),
            setup_code: None,
            sandbox: Some(id.clone()),
            local_key: None,
        },
    )
    .map_err(|e| ApiError(Error::Internal(e)))?;
    child.set_flat_app_hosts(hub.flat_app_hosts());
    if ai_mode == "live" {
        child.set_sandbox_ai_mode(homebase_server::ai::SandboxAiMode::Live {
            parent: std::sync::Arc::downgrade(hub),
            remaining: std::sync::Arc::new(std::sync::atomic::AtomicU32::new(
                homebase_server::ai::SANDBOX_LIVE_CALL_LIMIT,
            )),
        });
    } else {
        child.set_sandbox_ai_mode(homebase_server::ai::SandboxAiMode::Stub);
    }
    let child = std::sync::Arc::new(child);
    let router = crate::router_shared(child.clone());
    let create_time = homestead_core::timefmt::now();
    state.sandboxes.map.lock().expect("sandboxes lock").insert(
        id.clone(),
        Sandbox {
            router,
            hub: child,
            token: session.token.clone(),
            creator: who.path(),
            ai_mode: ai_mode.to_string(),
            create_time: create_time.clone(),
            last_used: Instant::now(),
        },
    );
    hub.store
        .log_auth(&who.path(), "sandbox.create", &format!("sandboxes/{id}"))?;
    let origin = hub.origin();
    Ok(json!({
        "path": format!("sandboxes/{id}"),
        "id": id,
        "api_base": format!("{origin}/sandboxes/{id}/v1"),
        "token": session.token,
        "preview_origin": homebase_server::hosts::app_origin(&origin, "<app>", Some(&id), hub.flat_app_hosts()),
        "ai_mode": ai_mode,
        "sample_data": summary,
        "copied_apps": copied,
        "create_time": create_time,
    }))
}

pub async fn list(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    allowed(&who)?;
    let state = crate::homestead_state(&hub);
    let mut map = state.sandboxes.map.lock().expect("sandboxes lock");
    Sandboxes::prune(&mut map);
    let results: Vec<Value> = map
        .iter()
        .filter(|(_, s)| who.is_admin() || s.creator == who.path())
        .map(|(id, s)| json!({"path": format!("sandboxes/{id}"), "id": id, "creator": s.creator, "ai_mode": s.ai_mode, "create_time": s.create_time}))
        .collect();
    ok_json(json!({"results": results}))
}

pub async fn delete(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    allowed(&who)?;
    let state = crate::homestead_state(&hub);
    let mut map = state.sandboxes.map.lock().expect("sandboxes lock");
    match map.get(&id) {
        Some(s) if who.is_admin() || s.creator == who.path() => {
            map.remove(&id);
            Ok(ok_json(json!({}))?)
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "sandboxes/{id} not found"
        )))),
    }
}

/// `POST /v1/sandboxes/{id}:previewUrl` — returns a signed preview URL for a
/// sandbox app as a chosen sandbox person (default `people/sandbox-admin`).
pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    allowed(&who)?;
    let Some((id, "previewUrl")) = id_method.split_once(':') else {
        return Err(ApiError(Error::NotFound(format!(
            "no method at sandboxes/{id_method}"
        ))));
    };
    let body = parse_json(&body)?;
    let app = body
        .get("app")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("app is required")))?;
    let path = body
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("/");
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let person = body.get("as").and_then(Value::as_str);
    let url = crate::mcp_ext::signed_preview_as(&hub, &who, id, app, &path, person)?;
    ok_json(json!({ "url": url }))
}

async fn forward(router: Router, mut req: Request, path: &str, host: Option<String>) -> Response {
    // Drop the outer router's matched path, so the sandbox routes afresh,
    // while preserving front-door provenance markers.
    let fd_client = req
        .extensions()
        .get::<homebase_server::frontdoor::FrontDoorClient>()
        .cloned();
    let fd_sni = req
        .extensions()
        .get::<homebase_server::frontdoor::FrontDoorSni>()
        .cloned();
    let ts_client = req
        .extensions()
        .get::<homebase_server::tailscale::TailscaleClient>()
        .cloned();
    req.extensions_mut().clear();
    if let Some(c) = fd_client {
        req.extensions_mut().insert(c);
    }
    if let Some(s) = fd_sni {
        req.extensions_mut().insert(s);
    }
    if let Some(t) = ts_client {
        req.extensions_mut().insert(t);
    }
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    match format!("{path}{query}").parse::<Uri>() {
        Ok(uri) => *req.uri_mut() = uri,
        Err(_) => return ApiError(Error::invalid("bad path")).into_response(),
    }
    if let Some(h) = host {
        if let Ok(v) = HeaderValue::from_str(&h) {
            req.headers_mut().insert(header::HOST, v);
        }
    }
    match router.oneshot(req).await {
        Ok(res) => res,
        Err(never) => match never {},
    }
}

/// `ANY /sandboxes/{id}/{*rest}`: the sandbox's own API.
pub async fn proxy(
    State(hub): State<AppState>,
    Path((id, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    let state = crate::homestead_state(&hub);
    match state.sandboxes.router(&id) {
        Some(router) => forward(router, req, &format!("/{rest}"), None).await,
        None => ApiError(Error::NotFound(format!("sandboxes/{id} not found"))).into_response(),
    }
}

/// Pages on `{app}--{sandbox}.apps.{host}`: the sandbox's app pages.
pub async fn preview(hub: &Hub, host: &str, req: Request<Body>) -> Option<Response> {
    let homebase_server::hosts::Host::Preview { app, sandbox } =
        homebase_server::hosts::classify(host)
    else {
        return None;
    };
    let state = crate::homestead_state(hub);
    let router = state.sandboxes.router(sandbox)?;
    let path = req.uri().path().to_string();
    // Inside, the sandbox serves the app on its usual host.
    Some(forward(router, req, &path, Some(format!("{app}.apps.sandbox"))).await)
}

/// Pre-routing interceptor for preview hosts (`{app}--{sandbox}.apps.{host}`),
/// routing both pages and `/v1/...` API calls to that sandbox.
pub async fn intercept_preview_host(
    hub: &Hub,
    req: Request,
) -> homebase_server::library::InterceptOutcome {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    let is_preview = matches!(
        homebase_server::hosts::classify(&host),
        homebase_server::hosts::Host::Preview { .. }
    );
    if !is_preview {
        return homebase_server::library::InterceptOutcome::Continue(Box::new(req));
    }
    homebase_server::library::InterceptOutcome::Respond(match preview(hub, &host, req).await {
        Some(res) => res,
        None => ApiError(Error::NotFound(
            "that sandbox is gone; make a new one".into(),
        ))
        .into_response(),
    })
}

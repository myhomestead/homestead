//! The hub's HTTP API, shaped after the AEP standard (<https://aep.dev>).
//!
//! Records (every core collection):
//!
//! | Method | Route | AEP |
//! | --- | --- | --- |
//! | List | `GET /v1/{collection}` | 132, 158, 160 |
//! | Create | `POST /v1/{collection}?id=` | 133 |
//! | Get | `GET /v1/{collection}/{id}` | 131 |
//! | Update | `PATCH /v1/{collection}/{id}` (JSON Merge Patch, `If-Match`) | 134, 154 |
//! | Delete | `DELETE /v1/{collection}/{id}` (soft) | 135, 164 |
//! | Undelete | `POST /v1/{collection}/{id}:undelete` | 136, 164 |
//! | List revisions | `GET /v1/{collection}/{id}/revisions` | 162 |
//!
//! Sign-in, apps, invites and devices are in [`auth`]. Every route except
//! setup, passkey sign-in and invite claims needs `Authorization: Bearer`.

pub mod actions_api;
pub mod ai;
pub mod auth;
pub mod auth_v2;
pub mod backups;
pub mod blobs;
pub mod console;
pub mod expand;
pub mod hooks_api;
pub mod hooks_runtime;
pub mod hosts;
pub mod library;
pub mod mcp;
pub mod oauth;
pub mod openapi;
pub mod ops;
pub mod blueprints_api;
pub mod permissions;
pub mod preprocess;
pub mod proposals;
pub mod search;
pub mod serve;
pub mod static_site;
pub mod sync;

use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use homestead_core::{Access, Collection, Error, ListParams, Resource};
use serde::Deserialize;
use serde_json::{json, Value};

use auth::Auth;
pub use auth::{parse_cors_origin, parse_cors_origins, Config, Hub};
pub use library::{
    Homestead, HomesteadBuilder, HomesteadConfig, HomesteadHandle, LocalActionContext,
    LocalActionHandler, LocalActionSpec, LocalAfterChangeHook, LocalBeforeHook, LocalHookContext,
    McpExtension, RecordEvent,
};
pub use static_site::StaticSiteConfig;

pub type AppState = Arc<Hub>;

/// Maximum MCP JSON-RPC request body size (16 MiB).
pub const MCP_BODY_LIMIT: usize = 16 * 1024 * 1024;

/// Builds the API router and starts background workers when inside a Tokio runtime.
pub fn router(hub: Hub) -> Router {
    router_shared(Arc::new(hub))
}

/// Like [`router`], for a hub that's already shared.
pub fn router_shared(hub: Arc<Hub>) -> Router {
    hub.set_shared();
    if tokio::runtime::Handle::try_current().is_ok() {
        backups::start(hub.clone());
        hooks_runtime::start(hub.clone());
        search::SearchIndexer::start(hub.clone());
        sync::start_remote_change_poller(hub.clone());
        let startup_hooks = hub.extensions.take_startup_hooks();
        if !startup_hooks.is_empty() {
            let hb = HomesteadHandle { hub: hub.clone() };
            for sh in startup_hooks {
                tokio::spawn(sh(hb.clone()));
            }
        }
    }
    let r = Router::new()
        .route("/v1/capabilities", get(capabilities))
        .route(
            "/v1/homestead",
            get(auth::get_homestead).patch(auth::update_homestead),
        )
        .route("/v1/homestead/stats", get(auth::stats))
        .route(
            "/v1/homestead:createRecoveryKey",
            post(backups::create_recovery_key),
        )
        .route("/v1/homestead:backup", post(backups::backup_now))
        .route("/v1/homestead:verifyBackup", post(backups::verify_backup))
        .route(
            "/v1/homestead:restore",
            post(backups::restore).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/v1/homestead:restoreFromFolder",
            post(backups::restore_from_folder),
        )
        .route(
            "/v1/homestead/backup-settings",
            get(backups::get_settings).patch(backups::set_settings),
        )
        .route("/v1/backups", get(backups::list))
        .route("/v1/changes", get(sync::changes))
        .route("/v1/changes:stream", get(sync::stream))
        .route("/v1/access-log", get(sync::access_log))
        .route("/v1/backups/{name}", get(backups::download))
        .route(
            "/v1/homestead/ai-settings",
            get(ai::get_settings).patch(ai::patch_settings),
        )
        .route(
            "/v1/homestead/agent-guardrails",
            get(permissions::get_agent_guardrails).patch(permissions::patch_agent_guardrails),
        )
        .route("/v1/homestead/ai-models", get(ai::list_models))
        .route("/v1/homestead/ai-settings:test", post(ai::test_settings))
        .route("/v1/ai/capabilities", get(ai::get_capabilities))
        .route("/v1/ai:generate", post(ai::post_generate))
        .route("/v1/ai/openai/v1/models", get(ai::openai_list_models))
        .route(
            "/v1/ai/openai/v1/chat/completions",
            post(ai::openai_chat_completions),
        )
        .route("/v1/search", get(search_records))
        .route("/v1/search:reindex", post(reindex_search))
        .route("/v1/operations", get(proposals::list_operations))
        .route(
            "/v1/operations/{id}",
            get(proposals::get_operation).post(proposals::operation_method),
        )
        .route(
            "/v1/proposals",
            get(proposals::list_proposals).post(proposals::create_proposal),
        )
        .route(
            "/v1/proposals/{id}",
            get(proposals::get_proposal).post(proposals::proposal_method),
        )
        .route(
            "/v1/groups",
            get(permissions::list_groups).post(permissions::create_group),
        )
        .route(
            "/v1/groups/{id}",
            get(permissions::get_group)
                .patch(permissions::update_group)
                .delete(permissions::delete_group),
        )
        .route(
            "/v1/groups/{id}/members",
            get(permissions::list_group_members).post(permissions::add_group_member),
        )
        .route(
            "/v1/groups/{id}/members/{*member}",
            delete(permissions::remove_group_member),
        )
        .route(
            "/v1/grants",
            get(permissions::list_grants).post(permissions::create_grant),
        )
        .route("/v1/grants/{id}", delete(permissions::delete_grant))
        .route("/v1/tokens:attenuate", post(permissions::attenuate_token))
        .route("/v1/policies:explain", post(permissions::explain_policy))
        .route(
            "/v1/workers",
            get(hooks_api::list_workers).post(hooks_api::create_worker),
        )
        .route(
            "/v1/workers/{id}",
            get(hooks_api::get_worker)
                .patch(hooks_api::update_worker)
                .delete(hooks_api::delete_worker)
                .post(hooks_api::worker_method),
        )
        .route(
            "/v1/hooks",
            get(hooks_api::list_hooks).post(hooks_api::create_hook),
        )
        .route(
            "/v1/hooks/{id}",
            get(hooks_api::get_hook)
                .patch(hooks_api::update_hook)
                .delete(hooks_api::delete_hook),
        )
        .route(
            "/v1/actions",
            get(actions_api::list_actions).post(actions_api::create_action),
        )
        .route(
            "/v1/actions/{id}",
            get(actions_api::get_action)
                .patch(actions_api::update_action)
                .delete(actions_api::delete_action)
                .post(actions_api::action_method),
        )
        .route(
            "/v1/schedules",
            get(hooks_api::list_schedules).post(hooks_api::create_schedule),
        )
        .route(
            "/v1/schedules/{id}",
            get(hooks_api::get_schedule)
                .patch(hooks_api::update_schedule)
                .delete(hooks_api::delete_schedule)
                .post(hooks_api::schedule_method),
        )
        .route("/v1/invocations", get(hooks_api::list_invocations))
        .route(
            "/v1/invocations/{id}",
            get(hooks_api::get_invocation).post(hooks_api::invocation_method),
        )
        .route("/v1/blueprints", get(blueprints_api::list_blueprints))
        .route("/v1/blueprints:plan", post(blueprints_api::plan_blueprint))
        .route("/v1/blueprints:apply", post(blueprints_api::apply_blueprint))
        .route("/v1/blueprints:export", get(blueprints_api::export_blueprint))
        .route(
            "/v1/blueprints/{id}",
            get(blueprints_api::get_blueprint)
                .delete(blueprints_api::delete_blueprint)
                .post(blueprints_api::blueprint_method),
        )
        .route(
            "/v1/mcp/prompts",
            get(blueprints_api::list_mcp_prompts).post(blueprints_api::upsert_mcp_prompt),
        )
        .route(
            "/v1/mcp/prompts/{name}",
            delete(blueprints_api::delete_mcp_prompt),
        )
        .route("/v1/mcp/sessions", get(mcp::list_sessions))
        .route("/llms.txt", get(blueprints_api::llms_txt))
        .route(
            "/v1/links",
            get(list_links).post(create_link).delete(delete_link),
        )
        .route("/v1/types", get(list_types).post(create_type))
        .route(
            "/v1/types/{*name}",
            get(get_type).patch(update_type).delete(delete_type),
        )
        .route("/v1/types:typescript", get(list_types_typescript))
        .route("/v1/openapi.json", get(openapi::get_spec))
        .route("/v1/auth-events", get(auth::list_auth_events))
        .route(
            "/v1/blobs",
            get(blobs::list)
                .post(blobs::upload)
                .layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/v1/blobs/{id}",
            get(blobs::get)
                .head(blobs::head)
                .post(blobs::method)
                .delete(blobs::delete),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(oauth::protected_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth::server_metadata),
        )
        .route("/oauth/register", post(oauth::register))
        .route("/oauth/authorize", get(oauth::authorize))
        .route("/oauth/device/authorize", post(oauth::device_authorize))
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/revoke", post(oauth::revoke))
        .route(
            "/v1/device-authorizations/{code}",
            get(oauth::get_device_authorization).post(oauth::decide_device_authorization),
        )
        .route(
            "/v1/oauth-requests/{id}",
            get(oauth::get_request).post(oauth::decide),
        )
        .route("/v1/agent-connections", get(oauth::list_connections))
        .route(
            "/v1/agent-connections/{id}",
            delete(oauth::delete_connection).patch(oauth::patch_connection),
        )
        .route(
            "/mcp",
            post(mcp::handle)
                .get(mcp::handle_get)
                .delete(mcp::handle_delete)
                .layer(DefaultBodyLimit::max(MCP_BODY_LIMIT)),
        )
        .route("/v1/sessions/{id}", get(auth::get_session))
        .route("/v1/auth/config", get(auth_v2::public_config))
        .route(
            "/v1/auth/settings",
            get(auth_v2::get_settings).patch(auth_v2::update_settings),
        )
        .route("/v1/auth/me", get(auth_v2::me))
        .route("/v1/auth:signUp", post(auth_v2::sign_up))
        .route(
            "/v1/auth:signInWithPassword",
            post(auth_v2::sign_in_with_password),
        )
        .route("/v1/auth:signOut", post(auth_v2::sign_out))
        .route("/v1/auth:changePassword", post(auth_v2::change_password))
        .route(
            "/v1/auth:requestPasswordReset",
            post(auth_v2::request_password_reset),
        )
        .route(
            "/v1/auth:confirmPasswordReset",
            post(auth_v2::confirm_password_reset),
        )
        .route("/v1/auth:createInvite", post(auth_v2::create_invite))
        .route("/v1/auth/invites", get(auth_v2::list_invites))
        .route("/v1/auth/invites/{id}", delete(auth_v2::revoke_invite))
        .route(
            "/v1/auth/oauth/providers",
            get(auth_v2::list_oauth_providers).post(auth_v2::upsert_oauth_provider),
        )
        .route(
            "/v1/auth/oauth/providers/{id}",
            delete(auth_v2::delete_oauth_provider),
        )
        .route(
            "/v1/auth/oauth/{provider}/callback",
            get(auth_v2::oauth_callback),
        )
        .route(
            "/v1/auth/oauth/{provider_action}",
            get(auth_v2::start_oauth_get).post(auth_v2::start_oauth_post),
        )
        .route("/v1/auth/identities", get(auth_v2::list_identities))
        .route(
            "/v1/auth/identities/{id}",
            delete(auth_v2::unlink_identity),
        )
        .route(
            "/v1/auth/passkeys",
            get(auth::list_my_passkeys),
        )
        .route(
            "/v1/auth/passkeys/{id}",
            delete(auth::delete_my_passkey),
        )
        .route(
            "/v1/auth/passkeys:startRegistration",
            post(auth::start_my_passkey_registration),
        )
        .route(
            "/v1/auth/passkeys:finishRegistration",
            post(auth::finish_my_passkey_registration),
        )
        .route(
            "/v1/superusers:bootstrap",
            post(auth_v2::bootstrap_superuser),
        )
        .route(
            "/v1/superusers:signInWithPassword",
            post(auth_v2::sign_in_superuser),
        )
        .route(
            "/v1/superusers",
            get(auth_v2::list_superusers).post(auth_v2::create_superuser),
        )
        .route(
            "/v1/superusers/{id}",
            delete(auth_v2::delete_superuser).post(auth_v2::superuser_method),
        )
        .route(
            "/v1/superusers/{id}/devices",
            get(auth::list_superuser_devices),
        )
        .route(
            "/v1/superusers/{id}/devices/{tok}",
            delete(auth::remove_superuser_device),
        )
        .route(
            "/v1/superusers/{id}/passkeys",
            get(auth::list_superuser_passkeys),
        )
        .route(
            "/v1/superusers/{id}/passkeys/{pk}",
            delete(auth::delete_superuser_passkey),
        )
        .route("/v1/apps", get(auth::list_apps).post(auth::create_app))
        .route(
            "/v1/apps/{id}/ai-policy",
            get(ai::get_app_policy).patch(ai::patch_app_policy),
        )
        .route(
            "/v1/apps/{id}/guardrails",
            get(permissions::get_app_guardrails).patch(permissions::patch_app_guardrails),
        )
        .route(
            "/v1/apps/{id}",
            get(auth::get_app)
                .delete(auth::delete_app)
                .post(auth::app_method),
        )
        .route("/v1/users/{id}/devices", get(auth::list_user_devices))
        .route(
            "/v1/users/{id}/devices/{tok}",
            delete(auth::remove_user_device),
        )
        .route("/v1/users/{id}/passkeys", get(auth::list_user_passkeys))
        .route(
            "/v1/users/{id}/passkeys/{pk}",
            delete(auth::delete_user_passkey),
        )
        .route(
            "/v1/{*tail}",
            get(dispatch_v1_get)
                .post(dispatch_v1_post)
                .patch(dispatch_v1_patch)
                .delete(dispatch_v1_delete),
        )
        .fallback(console::fallback);

    let mut app = r.with_state(hub.clone());
    let ext_factories = hub.extensions.take_router_factories();
    if !ext_factories.is_empty() {
        let hb = HomesteadHandle { hub: hub.clone() };
        for rf in ext_factories {
            app = app.merge(rf(hb.clone()));
        }
    }
    if let Some(hf) = hub.extensions.host_fallback() {
        let hb = HomesteadHandle { hub: hub.clone() };
        app = app.fallback_service(hf(hb));
    }

    if !hub.extensions.request_interceptors_snapshot().is_empty() {
        app = app.layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            run_request_interceptors,
        ));
    }

    app.layer(axum::middleware::from_fn_with_state(
        hub.clone(),
        cors_middleware,
    ))
    .layer(axum::middleware::from_fn_with_state(
        hub.clone(),
        mark_peer,
    ))
}

async fn run_request_interceptors(
    State(hub): State<AppState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let interceptors = hub.extensions.request_interceptors_snapshot();
    if !interceptors.is_empty() {
        let hb = HomesteadHandle { hub: hub.clone() };
        for interceptor in interceptors {
            match interceptor(hb.clone(), req).await {
                library::InterceptOutcome::Respond(res) => return res,
                library::InterceptOutcome::Continue(pass) => req = *pass,
            }
        }
    }
    next.run(req).await
}

async fn capabilities(State(hub): State<AppState>) -> ApiResult {
    let mut features = json!({
        "openapi": true,
        "mcp": true,
        "ai": true,
        "realtime": true,
        "hooks": true,
        "actions": true,
        "schedules": true,
        "openai_proxy": true,
        "proposal_revisions": true,
        "proposal_undo": true,
        "agent_guardrails": true,
    });
    if let Some(map) = features.as_object_mut() {
        for (k, v) in hub.extensions.capabilities_snapshot() {
            map.insert(k, json!(v));
        }
    }
    ok_json(json!({
        "edition": hub.edition_name(),
        "features": features,
    }))
}

const CORS_ALLOW_METHODS: &str = "GET, HEAD, POST, PATCH, DELETE, OPTIONS";
const CORS_ALLOW_HEADERS: &str =
    "Authorization, Content-Type, If-Match, If-None-Match, Range, Last-Event-ID, X-Homestead-Schema-Version";
const CORS_EXPOSE_HEADERS: &str = "ETag, Location, Content-Range, Content-Length, Accept-Ranges";

fn cors_allowed_origin(hub: &Hub, path: &str, origin: &str) -> Option<HeaderValue> {
    let norm = homestead_core::oauth::normalize_origin(origin)?;
    let canonical = parse_cors_origin(origin).ok()?;
    let is_explicit = hub.is_cors_origin_allowed(&canonical);
    let is_oauth_public = path.starts_with("/.well-known/")
        || matches!(path, "/oauth/register" | "/oauth/token" | "/oauth/revoke");
    let allowed = if is_oauth_public {
        homestead_core::oauth::is_loopback_origin(&norm)
            || norm.starts_with("https://")
            || is_explicit
    } else if path.starts_with("/v1/") {
        let is_blueprint_origin = url::Url::parse(&norm)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .is_some_and(|h| match crate::hosts::classify(&h) {
                crate::hosts::Host::App(slug) => hub.blueprint_site(slug).is_some(),
                _ => false,
            });
        homestead_core::oauth::is_loopback_origin(&norm)
            || is_blueprint_origin
            || is_explicit
            || hub
                .store
                .has_approved_oauth_origin(&norm)
                .unwrap_or(false)
    } else {
        false
    };
    if !allowed {
        return None;
    }
    HeaderValue::from_str(origin.trim()).ok()
}

/// Bearer-only CORS for external Client SDKs (loopback dev origins, Blueprint app
/// origins, approved OAuth client origins, and explicit `--cors-origins`). Never sets
/// `Access-Control-Allow-Credentials`, so browser cookies are never accepted cross-origin.
async fn cors_middleware(
    State(hub): State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let path = req.uri().path().to_string();
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let allow_origin = origin
        .as_deref()
        .and_then(|o| cors_allowed_origin(&hub, &path, o));

    if req.method() == axum::http::Method::OPTIONS {
        if let Some(allowed) = allow_origin {
            let mut res = StatusCode::NO_CONTENT.into_response();
            let h = res.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static(CORS_ALLOW_METHODS),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(CORS_ALLOW_HEADERS),
            );
            h.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
            h.insert(header::VARY, HeaderValue::from_static("Origin"));
            return res;
        }
    }

    let mut res = next.run(req).await;
    if let Some(allowed) = allow_origin {
        let h = res.headers_mut();
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, allowed);
        h.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static(CORS_EXPOSE_HEADERS),
        );
        h.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
    res
}

/// Reads or creates the desktop sign-in key beside the database
/// (`<db>.local-key`, readable only by this user).
pub fn local_key_for(db: &str) -> std::io::Result<String> {
    let path = format!("{db}.local-key");
    if let Ok(k) = std::fs::read_to_string(&path) {
        if k.trim().len() >= 32 {
            return Ok(k.trim().to_string());
        }
    }
    let key = homestead_core::ids::random(40);
    std::fs::write(&path, &key)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(key)
}

/// Normalizes an IP string (or `ip:port`) to a rate-limit bucket (IPv6 grouped by `/64`).
fn client_ip_bucket(raw: &str) -> Option<String> {
    let ip: std::net::IpAddr = raw
        .parse::<std::net::SocketAddr>()
        .map(|s| s.ip())
        .or_else(|_| raw.parse::<std::net::IpAddr>())
        .ok()?;
    Some(match ip {
        std::net::IpAddr::V4(v4) => v4.to_string(),
        std::net::IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    })
}

/// Normalizes `Host` / HTTP/2 `:authority`, rejects encoded path delimiters,
/// enforces `Host` allowlisting against DNS rebinding, and replaces spoofable
/// provenance headers (`X-Homestead-Peer`, `X-Homestead-Client-Ip`) with server truth.
async fn mark_peer(
    State(hub): State<AppState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    req.headers_mut().remove("x-homestead-peer");
    req.headers_mut().remove("x-homestead-client-ip");

    // 1. Canonicalize HTTP/2 `:authority` and HTTP/1.1 `Host` into a single `Host` header.
    let host_headers: Vec<&HeaderValue> = req.headers().get_all(header::HOST).iter().collect();
    if host_headers.len() > 1 {
        return (StatusCode::BAD_REQUEST, "Multiple Host headers").into_response();
    }
    let header_host = match host_headers.first() {
        Some(v) => match v.to_str() {
            Ok(s) => Some(s.trim().to_string()),
            Err(_) => return (StatusCode::BAD_REQUEST, "Invalid Host header").into_response(),
        },
        None => None,
    };
    let uri_authority = req.uri().authority().map(|a| a.as_str().trim().to_string());
    let canonical_host = match (header_host, uri_authority) {
        (Some(h), Some(a)) => {
            if !h.eq_ignore_ascii_case(&a) {
                return (
                    StatusCode::BAD_REQUEST,
                    "Host header conflicts with :authority",
                )
                    .into_response();
            }
            Some(h)
        }
        (Some(h), None) => Some(h),
        (None, Some(a)) => {
            let Ok(hv) = HeaderValue::from_str(&a) else {
                return (StatusCode::BAD_REQUEST, "Invalid :authority").into_response();
            };
            req.headers_mut().insert(header::HOST, hv);
            Some(a)
        }
        (None, None) => None,
    };

    // 2. Reject percent-encoded path/method delimiters (`%3A`, `%2F`, `%5C`, `%2E`, `%00`)
    //    before any Axum route matching runs.
    if crate::hosts::has_encoded_path_delimiter(req.uri().path()) {
        return (
            StatusCode::BAD_REQUEST,
            "Encoded path delimiters are not allowed",
        )
            .into_response();
    }

    let connect_ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);

    // 3. Enforce `Host` allowlisting against DNS rebinding attacks.
    if let Some(h) = canonical_host.as_deref() {
        if !crate::hosts::allowed_local_host(&hub, h) {
            return (
                StatusCode::MISDIRECTED_REQUEST,
                "Host header is not allowed for this Homestead",
            )
                .into_response();
        }
    }

    if connect_ip.is_some_and(|c| c.ip().is_loopback()) {
        req.headers_mut()
            .insert("x-homestead-peer", HeaderValue::from_static("loopback"));
    }
    if let Some(bucket) = connect_ip.and_then(|c| client_ip_bucket(&c.to_string())) {
        if let Ok(val) = HeaderValue::from_str(&bucket) {
            req.headers_mut().insert("x-homestead-client-ip", val);
        }
    }
    next.run(req).await
}

/// Errors as RFC 9457 problem details.
pub struct ApiError(pub Error);

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Error::Problem {
            status,
            title,
            detail,
            field_errors,
        } = self.0
        {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY);
            let mut body = json!({
                "type": "about:blank",
                "title": title,
                "status": code.as_u16(),
                "detail": detail,
            });
            if let Some(fe) = field_errors {
                if !fe.is_empty() {
                    body["field_errors"] = json!(fe);
                }
            }
            let mut res = (code, Json(body)).into_response();
            res.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/problem+json"),
            );
            return res;
        }
        let (status, title) = match &self.0 {
            Error::InvalidArgument(_) => (StatusCode::BAD_REQUEST, "Invalid argument"),
            Error::Unauthenticated(_) => (StatusCode::UNAUTHORIZED, "Unauthenticated"),
            Error::PermissionDenied(_) => (StatusCode::FORBIDDEN, "Permission denied"),
            Error::NotFound(_) => (StatusCode::NOT_FOUND, "Not found"),
            Error::AlreadyExists(_) => (StatusCode::CONFLICT, "Already exists"),
            Error::ResourceExhausted(_) => (StatusCode::TOO_MANY_REQUESTS, "Too many requests"),
            Error::FailedPrecondition(_) => {
                (StatusCode::PRECONDITION_FAILED, "Failed precondition")
            }
            Error::Problem { .. } => unreachable!(),
            Error::Database(_) | Error::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        };
        let detail = match &self.0 {
            // Don't leak database details to callers.
            Error::Database(e) => {
                eprintln!("database error: {e}");
                "something went wrong in your Homestead".to_string()
            }
            Error::Internal(e) => {
                eprintln!("internal error: {e}");
                "something went wrong in your Homestead".to_string()
            }
            other => other.to_string(),
        };
        let body = json!({
            "type": "about:blank",
            "title": title,
            "status": status.as_u16(),
            "detail": detail,
        });
        let mut res = (status, Json(body)).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if status == StatusCode::UNAUTHORIZED {
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        res
    }
}

pub type ApiResult = Result<Response, ApiError>;

pub(crate) fn if_match(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::IF_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

pub(crate) fn schema_version(headers: &HeaderMap) -> Result<Option<u32>, ApiError> {
    let Some(raw) = headers.get("x-homestead-schema-version") else {
        return Ok(None);
    };
    let text = raw
        .to_str()
        .map_err(|_| {
            ApiError(Error::invalid(
                "X-Homestead-Schema-Version must be a positive integer",
            ))
        })?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    let ver: u32 = text
        .parse()
        .ok()
        .filter(|&v| v >= 1)
        .ok_or_else(|| {
            ApiError(Error::invalid(
                "X-Homestead-Schema-Version must be a positive integer",
            ))
        })?;
    Ok(Some(ver))
}

fn resource_response(res: &Resource) -> Response {
    let mut out = Json(res.to_json()).into_response();
    if let Ok(tag) = HeaderValue::from_str(&res.etag()) {
        out.headers_mut().insert(header::ETAG, tag);
    }
    out
}

pub fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError(Error::invalid(format!(
            "request body is not valid JSON: {e}"
        )))
    })
}

pub fn ok_json(value: impl serde::Serialize) -> ApiResult {
    Ok(Json(value).into_response())
}

#[derive(Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    collection: Option<String>,
    filter: Option<String>,
    mode: Option<String>,
    fields: Option<String>,
    #[serde(default)]
    recency_boost: bool,
    max_page_size: Option<usize>,
}

async fn search_records(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    Query(q): Query<SearchQuery>,
) -> ApiResult {
    let query = q.q.as_deref().unwrap_or("").trim().to_string();
    let mode = search::SearchMode::parse(q.mode.as_deref())?;
    if query.is_empty() {
        return ok_json(json!({
            "results": [],
            "mode_used": if mode == search::SearchMode::Semantic { "semantic" } else { "fts" }
        }));
    }
    let collections: Option<Vec<String>> = q.collection.as_deref().and_then(|raw| {
        let list: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        (!list.is_empty()).then_some(list)
    });
    let fields: Option<Vec<String>> = q.fields.as_deref().and_then(|raw| {
        let list: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        (!list.is_empty()).then_some(list)
    });
    let limit = q
        .max_page_size
        .unwrap_or(homestead_core::search::DEFAULT_SEARCH_LIMIT);
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    let hub_bg = hub.clone();
    let req = search::SearchRequest {
        query,
        collections,
        filter: q.filter,
        mode,
        limit,
        fields,
        recency_boost: q.recency_boost,
    };
    let resp = tokio::task::spawn_blocking(move || {
        search::execute_search(&hub_bg, &who, Some(&actor), req)
    })
    .await
    .map_err(|e| ApiError(Error::Internal(format!("search task failed: {e}"))))??;
    ok_json(resp)
}

#[derive(Deserialize, Default)]
struct ReindexRequest {
    collection: Option<String>,
    #[serde(default)]
    force: bool,
}

async fn reindex_search(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    if !actor.is_superuser || actor.is_agent {
        return Err(ApiError(Error::PermissionDenied(
            "only direct superusers can trigger search reindexing".into(),
        )));
    }
    let req: ReindexRequest = if body.is_empty() {
        ReindexRequest::default()
    } else {
        serde_json::from_slice(&body)
            .map_err(|e| ApiError(Error::invalid(format!("invalid JSON body: {e}"))))?
    };
    let collection = req
        .collection
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let force = req.force;
    let hub_bg = hub.clone();
    let report =
        tokio::task::spawn_blocking(move || search::reindex(&hub_bg, collection.as_deref(), force))
            .await
            .map_err(|e| ApiError(Error::Internal(format!("reindex task failed: {e}"))))??;
    hub.store.log_auth(&who.path(), "search.reindex", "search")?;
    ok_json(report)
}

async fn list_types(State(hub): State<AppState>, Auth(_): Auth) -> ApiResult {
    ok_json(json!({ "results": hub.collections()? }))
}

async fn list_types_typescript(State(hub): State<AppState>, headers: HeaderMap) -> ApiResult {
    let who = auth::require_read_or_admin_nav(&hub, &headers)?;
    let collections = match &who {
        homestead_core::Principal::App { .. } => hub
            .collections()?
            .into_iter()
            .filter(|c| who.can(Access::Read, &c.name))
            .collect(),
        _ => hub.collections()?,
    };
    let mut res = (StatusCode::OK, console::sdk_typescript(&collections)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(res)
}

async fn create_type(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let decision = hub.store.evaluate_schema_policy(&who, true);
    let body = parse_json(&body)?;
    let spec: Collection = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("collection spec isn't valid: {e}"))))?;
    match decision {
        homestead_core::Decision::Allow => {
            let created = hub.store.register_collection(&spec, &who.path())?;
            hub.store
                .log_auth(&who.path(), "type.create", &format!("types/{}", created.name))?;
            hub.extensions.notify_schema_observers(&hub);
            ok_json(created)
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
                    changes: vec![homestead_core::ProposalChange::SchemaCreate {
                        spec: Box::new(spec),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )?;
            Ok(proposals::accepted_operation(&op))
        }
        homestead_core::Decision::Deny { reason } => Err(ApiError(Error::PermissionDenied(reason))),
    }
}

async fn get_type(
    State(hub): State<AppState>,
    Auth(_): Auth,
    Path(name): Path<String>,
) -> ApiResult {
    let name = name.trim_matches('/').to_string();
    let coll = hub.store.collection(&name)?;
    let mut val =
        serde_json::to_value(&coll).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    let hooks = hub.store.hook_summaries_for_collection(&name)?;
    let actions = hub.store.action_summaries_for_collection(&name)?;
    if let Some(obj) = val.as_object_mut() {
        obj.insert("hooks".into(), json!(hooks));
        obj.insert("actions".into(), json!(actions));
    }
    ok_json(val)
}

async fn update_type(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(name): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let name = name.trim_matches('/').to_string();
    let decision = hub.store.evaluate_schema_policy(&who, true);
    let body = parse_json(&body)?;
    let Some(obj) = body.as_object() else {
        return Err(ApiError(Error::invalid("update body must be a JSON object")));
    };
    let mut merged = hub.store.collection(&name)?;
    if let Some(v) = obj.get("name").and_then(Value::as_str) {
        if v != name {
            return Err(ApiError(Error::invalid(
                "collection name in body must match URL path",
            )));
        }
    }
    if let Some(parent_val) = obj.get("parent") {
        let req_parent = if parent_val.is_null() {
            None
        } else {
            Some(
                parent_val
                    .as_str()
                    .ok_or_else(|| ApiError(Error::invalid("parent must be a string or null")))?
                    .to_string(),
            )
        };
        if req_parent != merged.parent {
            return Err(ApiError(Error::invalid(
                "cannot change a collection's parent after creation",
            )));
        }
    }
    if let Some(v) = obj.get("type_name").and_then(Value::as_str) {
        merged.type_name = v.to_string();
    }
    if let Some(v) = obj.get("id_prefix").and_then(Value::as_str) {
        merged.id_prefix = v.to_string();
    }
    if let Some(v) = obj.get("description").and_then(Value::as_str) {
        merged.description = v.to_string();
    }
    if let Some(fields_val) = obj.get("fields") {
        merged.fields = serde_json::from_value(fields_val.clone())
            .map_err(|e| ApiError(Error::invalid(format!("fields aren't valid: {e}"))))?;
    }
    if let Some(policy_val) = obj.get("policy") {
        merged.policy = if policy_val.is_null() {
            None
        } else {
            Some(serde_json::from_value(policy_val.clone()).map_err(|e| {
                ApiError(Error::invalid(format!("policy isn't valid: {e}")))
            })?)
        };
    }
    match decision {
        homestead_core::Decision::Allow => {
            let updated = hub.store.update_collection(&merged, &who.path())?;
            hub.store
                .log_auth(&who.path(), "type.update", &format!("types/{}", updated.name))?;
            hub.extensions.notify_schema_observers(&hub);
            ok_json(updated)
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
                    changes: vec![homestead_core::ProposalChange::SchemaUpdate {
                        name,
                        patch: body,
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )?;
            Ok(proposals::accepted_operation(&op))
        }
        homestead_core::Decision::Deny { reason } => Err(ApiError(Error::PermissionDenied(reason))),
    }
}

#[derive(Deserialize, Default)]
struct DeleteTypeQuery {
    #[serde(default)]
    force: bool,
}

async fn delete_type(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(name): Path<String>,
    Query(q): Query<DeleteTypeQuery>,
) -> ApiResult {
    let name = name.trim_matches('/').to_string();
    let decision = hub.store.evaluate_schema_policy(&who, true);
    match decision {
        homestead_core::Decision::Allow => {
            hub.store.delete_collection_force(&name, q.force)?;
            hub.store
                .log_auth(&who.path(), "type.delete", &format!("types/{name}"))?;
            hub.extensions.notify_schema_observers(&hub);
            ok_json(json!({ "deleted": true, "name": name }))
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
                    changes: vec![homestead_core::ProposalChange::SchemaDelete {
                        name,
                        force: q.force,
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )?;
            Ok(proposals::accepted_operation(&op))
        }
        homestead_core::Decision::Deny { reason } => Err(ApiError(Error::PermissionDenied(reason))),
    }
}

#[derive(Deserialize, Default)]
struct ListQuery {
    max_page_size: Option<i64>,
    page_token: Option<String>,
    filter: Option<String>,
    order_by: Option<String>,
    #[serde(default)]
    show_deleted: bool,
    search: Option<String>,
    search_mode: Option<String>,
    expand: Option<String>,
}

#[derive(Deserialize, Default)]
struct CreateQuery {
    id: Option<String>,
    expand: Option<String>,
}

#[derive(Deserialize, Default)]
struct DeleteRecordQuery {
    #[serde(default)]
    force: bool,
}

fn clean_v1_tail(tail: &str) -> Result<Vec<&str>, ApiError> {
    let trimmed = tail.trim_matches('/');
    if trimmed.is_empty() {
        return Err(ApiError(Error::NotFound("not found".into())));
    }
    let segs: Vec<&str> = trimmed.split('/').collect();
    if segs.iter().any(|s| s.is_empty()) {
        return Err(ApiError(Error::invalid("path contains empty segment")));
    }
    Ok(segs)
}

/// Hierarchical `GET /v1/{*tail}` dispatcher:
/// - `.../{collection}/{id}/revisions` -> revision history
/// - `.../{collection}/{id}/grants` -> record grants
/// - odd segments -> AEP-132 List (supports AEP-159 `-` wildcards)
/// - even segments -> AEP-131 Get
async fn dispatch_v1_get(
    State(hub): State<AppState>,
    auth::OptionalAuth(who): auth::OptionalAuth,
    Path(tail): Path<String>,
    Query(q): Query<ListQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let segs = clean_v1_tail(&tail)?;
    if segs.len() >= 3 && segs.len() % 2 == 1 {
        let last = segs[segs.len() - 1];
        if last == "revisions" {
            if who.is_anonymous() {
                return Err(ApiError(Error::Unauthenticated("sign in first".into())));
            }
            let rec_path = segs[..segs.len() - 1].join("/");
            let schema_ver = schema_version(&headers)?;
            let revisions = ops::revisions_by_path_with_version(&hub, &who, &rec_path, schema_ver)?;
            return Ok(Json(json!({ "results": revisions })).into_response());
        }
        if last == "grants" {
            if who.is_anonymous() {
                return Err(ApiError(Error::Unauthenticated("sign in first".into())));
            }
            let rec_path = segs[..segs.len() - 1].join("/");
            return permissions::list_record_grants_by_path(&hub, &who, &rec_path);
        }
    }

    let trimmed = tail.trim_matches('/');
    if segs.len() % 2 == 1 {
        let parsed = homestead_core::paths::parse_collection_path(trimmed, true)?;
        if who.is_anonymous()
            && !hub
                .store
                .collection_has_verb_allow(&parsed.collection, homestead_core::RecordVerb::Read)?
        {
            return Err(ApiError(Error::Unauthenticated("sign in first".into())));
        }
        let schema_ver = schema_version(&headers)?;
        let expand_specs = match q.expand.as_deref() {
            Some(raw) if !raw.trim().is_empty() => expand::parse_expand_str(raw)?,
            _ => Vec::new(),
        };
        let parent_query = if parsed.parent.is_empty() && !parsed.has_wildcard {
            None
        } else {
            Some(parsed.to_parent_query())
        };
        let result = ops::list_with_version(
            &hub,
            &who,
            &parsed.collection,
            ListParams {
                parent: parent_query,
                max_page_size: q.max_page_size,
                page_token: q.page_token,
                filter: q.filter,
                order_by: q.order_by,
                show_deleted: q.show_deleted,
                owners: None,
                visibility: Default::default(),
                search: q.search,
                search_mode: q.search_mode,
            },
            schema_ver,
        )?;
        let results_json: Vec<Value> = result.results.iter().map(Resource::to_json).collect();
        let mut body = json!({
            "results": results_json,
        });
        if let Some(token) = result.next_page_token {
            body["next_page_token"] = token.into();
        }
        if !expand_specs.is_empty() {
            let roots = body["results"].as_array().map(Vec::as_slice).unwrap_or(&[]);
            let expanded = expand::resolve(&hub, &who, roots, &expand_specs, schema_ver);
            expand::attach_to_envelope(&mut body, expanded);
        }
        Ok(Json(body).into_response())
    } else {
        let parsed = homestead_core::paths::parse_resource_path(trimmed)?;
        if who.is_anonymous()
            && !hub
                .store
                .collection_has_verb_allow(&parsed.collection, homestead_core::RecordVerb::Read)?
        {
            return Err(ApiError(Error::Unauthenticated("sign in first".into())));
        }
        let schema_ver = schema_version(&headers)?;
        Ok(resource_response(&ops::visible_by_path_with_version(
            &hub,
            &who,
            &parsed.full_path(),
            Access::Read,
            schema_ver,
        )?))
    }
}

/// Hierarchical `POST /v1/{*tail}` dispatcher:
/// - odd segments without `:` -> AEP-133 Create (top-level or nested)
/// - odd segments with `:method` -> AEP-231 `:batchGet` or collection-level custom method/action
/// - even segments with `:method` -> AEP-164 `:undelete`, user methods, or record-level custom action
async fn dispatch_v1_post(
    State(hub): State<AppState>,
    Path(tail): Path<String>,
    Query(q): Query<CreateQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let segs = clean_v1_tail(&tail)?;
    let trimmed = tail.trim_matches('/');
    let last = *segs.last().expect("non-empty segments");
    let body = parse_json(&body)?;

    if segs.len() % 2 == 1 {
        if let Some((last_seg, method)) = last.split_once(':') {
            let coll_path_raw = if segs.len() == 1 {
                last_seg.to_string()
            } else {
                format!("{}/{last_seg}", segs[..segs.len() - 1].join("/"))
            };
            if method == "batchGet" {
                let parsed = homestead_core::paths::parse_collection_path(&coll_path_raw, true)?;
                return batch_get(&hub, &headers, &parsed, q.expand.as_deref(), body);
            }
            if segs.len() == 1 {
                if let Some(local) = hub.extensions.find_local_action(
                    homestead_core::ActionScope::Collection,
                    Some(last_seg),
                    method,
                ) {
                    let who = auth::require(&hub, &headers)?;
                    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                    return match library::invoke_local_action(
                        &hub, &who, &actor, &local, None, body,
                    )
                    .await?
                    {
                        proposals::MutationOutcome::Immediate(val) => ok_json(val),
                        proposals::MutationOutcome::Pending(op) => {
                            Ok(proposals::accepted_operation(&op))
                        }
                    };
                }
                if let Ok(action) = hub.store.find_action(
                    homestead_core::ActionScope::Collection,
                    Some(last_seg),
                    method,
                ) {
                    let who = auth::require(&hub, &headers)?;
                    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                    return match actions_api::invoke_action(
                        &hub, &who, &actor, &action, None, body,
                    )
                    .await?
                    {
                        proposals::MutationOutcome::Immediate(val) => ok_json(val),
                        proposals::MutationOutcome::Pending(op) => {
                            Ok(proposals::accepted_operation(&op))
                        }
                    };
                }
                return auth::collection_method(&hub, &headers, last_seg, method, body);
            }

            let parsed = homestead_core::paths::parse_collection_path(&coll_path_raw, false)?;
            let who = auth::require(&hub, &headers)?;
            let actor = auth::actor_from_headers(&hub, &headers, &who)?;
            let mut action_body = body;
            if !parsed.parent.is_empty() {
                if let Some(obj) = action_body.as_object_mut() {
                    obj.entry("parent".to_string())
                        .or_insert_with(|| Value::String(parsed.parent.clone()));
                }
            }
            if let Some(local) = hub.extensions.find_local_action(
                homestead_core::ActionScope::Collection,
                Some(&parsed.collection),
                method,
            ) {
                return match library::invoke_local_action(
                    &hub,
                    &who,
                    &actor,
                    &local,
                    None,
                    action_body,
                )
                .await?
                {
                    proposals::MutationOutcome::Immediate(val) => ok_json(val),
                    proposals::MutationOutcome::Pending(op) => {
                        Ok(proposals::accepted_operation(&op))
                    }
                };
            }
            if let Ok(action) = hub.store.find_action(
                homestead_core::ActionScope::Collection,
                Some(&parsed.collection),
                method,
            ) {
                return match actions_api::invoke_action(
                    &hub,
                    &who,
                    &actor,
                    &action,
                    None,
                    action_body,
                )
                .await?
                {
                    proposals::MutationOutcome::Immediate(val) => ok_json(val),
                    proposals::MutationOutcome::Pending(op) => {
                        Ok(proposals::accepted_operation(&op))
                    }
                };
            }
            return Err(ApiError(Error::NotFound(format!(
                "no method named \"{method}\""
            ))));
        }

        // Standard AEP-133 Create
        let parsed = homestead_core::paths::parse_collection_path(trimmed, false)?;
        let who = auth::optional(&hub, &headers, true)?;
        if who.is_anonymous() {
            if !hub
                .store
                .collection_has_verb_allow(&parsed.collection, homestead_core::RecordVerb::Create)?
            {
                return Err(ApiError(Error::Unauthenticated("sign in first".into())));
            }
            let ip = auth::client_ip(&headers);
            hub.limiter_check(
                &format!("anon-write:{}:{ip}", parsed.collection),
                30,
                std::time::Duration::from_secs(600),
            )?;
        }
        let _schema_ver = schema_version(&headers)?;
        if parsed.collection == "users" && parsed.parent.is_empty() {
            if who.is_anonymous() {
                return Err(ApiError(Error::Unauthenticated("sign in first".into())));
            }
            let mut user_body = body;
            let password = user_body
                .as_object_mut()
                .and_then(|o| o.remove("password"))
                .and_then(|v| v.as_str().map(str::to_string));
            let owner = user_body
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or("household");
            let decision = hub.store.evaluate_create_policy(
                &who,
                None,
                "users",
                "users",
                owner,
                &user_body,
            )?;
            match decision {
                homestead_core::Decision::Allow => {
                    if password.is_some() && hub.store.actor_context(&who)?.is_agent {
                        return Err(ApiError(Error::PermissionDenied(
                            "agents cannot set user passwords".into(),
                        )));
                    }
                    let res = hub.store.create_user_admin(
                        q.id.as_deref(),
                        user_body,
                        password.as_deref(),
                        &who.path(),
                    )?;
                    return Ok(resource_response(&res));
                }
                homestead_core::Decision::Deny { reason } => {
                    return Err(ApiError(Error::PermissionDenied(reason)));
                }
                homestead_core::Decision::RequireProposal { reason } => {
                    return Err(ApiError(Error::PermissionDenied(reason)));
                }
            }
        }
        let actor = auth::actor_from_headers(&hub, &headers, &who)?;
        return match ops::create_in_parent_or_propose(
            &hub,
            &who,
            Some(&actor),
            &parsed.collection,
            &parsed.parent,
            q.id.as_deref(),
            body,
        )
        .await?
        {
            proposals::MutationOutcome::Immediate(res) => Ok(resource_response(&res)),
            proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
        };
    }

    // Even segments: record-level custom method (`POST /v1/.../{id}:{method}`)
    let Some((last_id, method)) = last.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST {trimmed} needs a method, such as {last}:undelete"
        ))));
    };
    let record_path_raw = format!("{}/{last_id}", segs[..segs.len() - 1].join("/"));
    let parsed = homestead_core::paths::parse_resource_path(&record_path_raw)?;
    let canonical = parsed.full_path();
    let who = auth::require(&hub, &headers)?;

    match (parsed.collection.as_str(), parsed.parent.is_empty(), method) {
        (_, _, "undelete") => {
            let _schema_ver = schema_version(&headers)?;
            match ops::undelete_by_path_or_propose(
                &hub,
                &who,
                None,
                &canonical,
                if_match(&headers).as_deref(),
            )? {
                proposals::MutationOutcome::Immediate(res) => Ok(resource_response(&res)),
                proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
            }
        }
        ("users", true, m) => match auth_v2::user_custom_method(&hub, &who, &parsed.id, m, &body) {
            Some(res) => res,
            None => Err(ApiError(Error::NotFound(format!(
                "no method named \"{m}\""
            )))),
        },
        (coll, is_top_level, other) => {
            let rec_ref = if is_top_level {
                parsed.id.as_str()
            } else {
                canonical.as_str()
            };
            if let Some(local) = hub.extensions.find_local_action(
                homestead_core::ActionScope::Record,
                Some(coll),
                other,
            ) {
                let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                return match library::invoke_local_action(
                    &hub,
                    &who,
                    &actor,
                    &local,
                    Some(rec_ref),
                    body,
                )
                .await?
                {
                    proposals::MutationOutcome::Immediate(val) => ok_json(val),
                    proposals::MutationOutcome::Pending(op) => {
                        Ok(proposals::accepted_operation(&op))
                    }
                };
            }
            if let Ok(action) = hub.store.find_action(
                homestead_core::ActionScope::Record,
                Some(coll),
                other,
            ) {
                let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                return match actions_api::invoke_action(
                    &hub,
                    &who,
                    &actor,
                    &action,
                    Some(rec_ref),
                    body,
                )
                .await?
                {
                    proposals::MutationOutcome::Immediate(val) => ok_json(val),
                    proposals::MutationOutcome::Pending(op) => {
                        Ok(proposals::accepted_operation(&op))
                    }
                };
            }
            Err(ApiError(Error::NotFound(format!(
                "no method named \"{other}\""
            ))))
        }
    }
}

async fn dispatch_v1_patch(
    State(hub): State<AppState>,
    auth::OptionalAuth(who): auth::OptionalAuth,
    Path(tail): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let segs = clean_v1_tail(&tail)?;
    if !segs.len().is_multiple_of(2) {
        return Err(ApiError(Error::invalid(
            "PATCH requires a record resource path",
        )));
    }
    let parsed = homestead_core::paths::parse_resource_path(tail.trim_matches('/'))?;
    if who.is_anonymous() {
        if !hub
            .store
            .collection_has_verb_allow(&parsed.collection, homestead_core::RecordVerb::Update)?
        {
            return Err(ApiError(Error::Unauthenticated("sign in first".into())));
        }
        let ip = auth::client_ip(&headers);
        hub.limiter_check(
            &format!("anon-write:{}:{ip}", parsed.collection),
            30,
            std::time::Duration::from_secs(600),
        )?;
    }
    let canonical = parsed.full_path();
    let _schema_ver = schema_version(&headers)?;
    let patch = parse_json(&body)?;
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    match ops::update_by_path_or_propose(
        &hub,
        &who,
        Some(&actor),
        &canonical,
        patch,
        if_match(&headers).as_deref(),
    )
    .await?
    {
        proposals::MutationOutcome::Immediate(res) => {
            if parsed.collection == "users"
                && parsed.parent.is_empty()
                && res
                    .data
                    .get("disabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                let _ = hub
                    .store
                    .revoke_principal_sessions(&res.path(), &who.path());
            }
            Ok(resource_response(&res))
        }
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

async fn dispatch_v1_delete(
    State(hub): State<AppState>,
    auth::OptionalAuth(who): auth::OptionalAuth,
    Path(tail): Path<String>,
    Query(q): Query<DeleteRecordQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let segs = clean_v1_tail(&tail)?;
    if !segs.len().is_multiple_of(2) {
        return Err(ApiError(Error::invalid(
            "DELETE requires a record resource path",
        )));
    }
    let parsed = homestead_core::paths::parse_resource_path(tail.trim_matches('/'))?;
    if who.is_anonymous() {
        if !hub
            .store
            .collection_has_verb_allow(&parsed.collection, homestead_core::RecordVerb::Delete)?
        {
            return Err(ApiError(Error::Unauthenticated("sign in first".into())));
        }
        let ip = auth::client_ip(&headers);
        hub.limiter_check(
            &format!("anon-write:{}:{ip}", parsed.collection),
            30,
            std::time::Duration::from_secs(600),
        )?;
    }
    let canonical = parsed.full_path();
    let _schema_ver = schema_version(&headers)?;
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    match ops::delete_by_path_or_propose(
        &hub,
        &who,
        Some(&actor),
        &canonical,
        if_match(&headers).as_deref(),
        q.force,
    )
    .await?
    {
        proposals::MutationOutcome::Immediate(res) => {
            if parsed.collection == "users" && parsed.parent.is_empty() {
                let _ = hub
                    .store
                    .revoke_principal_sessions(&res.path(), &who.path());
            }
            Ok(resource_response(&res))
        }
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

const MAX_BATCH_GET: usize = 100;

/// AEP-231 batch get: `POST /v1/{collection_path}:batchGet` with `{"paths": [...], "expand"?: ...}`.
/// Supports nested collections and AEP-159 `-` wildcards in the URL prefix.
fn batch_get(
    hub: &Hub,
    headers: &HeaderMap,
    parsed_coll: &homestead_core::paths::ParsedCollectionPath,
    query_expand: Option<&str>,
    body: Value,
) -> ApiResult {
    let who = auth::require(hub, headers)?;
    let schema_ver = schema_version(headers)?;
    let mut expand_specs = match query_expand {
        Some(raw) if !raw.trim().is_empty() => expand::parse_expand_str(raw)?,
        _ => Vec::new(),
    };
    if let Some(body_expand) = body.get("expand") {
        let extra = expand::parse_expand_value(body_expand)?;
        if expand_specs.len() + extra.len() > expand::MAX_EXPAND_CLAUSES {
            return Err(ApiError(Error::invalid(format!(
                "expand supports at most {} paths",
                expand::MAX_EXPAND_CLAUSES
            ))));
        }
        expand_specs.extend(extra);
    }
    let Some(paths) = body.get("paths").and_then(Value::as_array) else {
        return Err(ApiError(Error::invalid(
            "paths must be an array of resource paths",
        )));
    };
    if paths.len() > MAX_BATCH_GET {
        return Err(ApiError(Error::invalid(format!(
            "batchGet supports at most {MAX_BATCH_GET} paths"
        ))));
    }
    let parent_query = parsed_coll.to_parent_query();
    let mut results = Vec::with_capacity(paths.len());
    for entry in paths {
        let Some(raw) = entry.as_str() else {
            return Err(ApiError(Error::invalid("every path must be a string")));
        };
        let full_path = if raw.contains('/') {
            let p = homestead_core::paths::parse_resource_path(raw)?;
            if p.collection != parsed_coll.collection || !parent_query.matches_parent(&p.parent) {
                return Err(ApiError(Error::invalid(format!(
                    "path \"{raw}\" does not belong to collection \"{}\"",
                    parsed_coll.collection
                ))));
            }
            p.full_path()
        } else {
            if raw.is_empty() {
                return Err(ApiError(Error::invalid("path must not be empty")));
            }
            if parsed_coll.has_wildcard {
                return Err(ApiError(Error::invalid(format!(
                    "bare id \"{raw}\" cannot be used with wildcard batchGet; pass full resource path"
                ))));
            }
            homestead_core::paths::join_resource_path(&parsed_coll.parent, &parsed_coll.segment, raw)
        };
        let rec =
            ops::visible_by_path_with_version(hub, &who, &full_path, Access::Read, schema_ver)?;
        results.push(rec.to_json());
    }
    let mut envelope = json!({ "results": results });
    if !expand_specs.is_empty() {
        let roots = envelope["results"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let expanded = expand::resolve(hub, &who, roots, &expand_specs, schema_ver);
        expand::attach_to_envelope(&mut envelope, expanded);
    }
    Ok(Json(envelope).into_response())
}

#[derive(Deserialize, Default)]
struct ListLinksQuery {
    path: Option<String>,
    relation: Option<String>,
    rel: Option<String>,
    direction: Option<String>,
}

async fn list_links(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListLinksQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
    let path = q
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("path query parameter is required")))?;
    let relation = q
        .relation
        .as_deref()
        .or(q.rel.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let direction = q
        .direction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let links = ops::link_list_with_version(&hub, &who, path, relation, direction, schema_ver)?;
    ok_json(json!({ "results": links }))
}

async fn create_link(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let _schema_ver = schema_version(&headers)?;
    let body = parse_json(&body)?;
    let from_path = body
        .get("from_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("from_path is required")))?;
    let relation = body
        .get("relation")
        .or_else(|| body.get("rel"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("relation is required")))?;
    let to_path = body
        .get("to_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("to_path is required")))?;
    match ops::link_create_or_propose(&hub, &who, None, from_path, relation, to_path)? {
        proposals::MutationOutcome::Immediate(created) => ok_json(created),
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

#[derive(Deserialize, Default)]
struct DeleteLinkQuery {
    from_path: Option<String>,
    relation: Option<String>,
    rel: Option<String>,
    to_path: Option<String>,
}

async fn delete_link(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<DeleteLinkQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let _schema_ver = schema_version(&headers)?;
    let from_path = q
        .from_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("from_path query parameter is required")))?;
    let relation = q
        .relation
        .as_deref()
        .or(q.rel.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("relation query parameter is required")))?;
    let to_path = q
        .to_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("to_path query parameter is required")))?;
    match ops::link_delete_or_propose(&hub, &who, None, from_path, relation, to_path)? {
        proposals::MutationOutcome::Immediate(deleted) => ok_json(deleted),
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

#[cfg(test)]
mod cors_tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[test]
    fn parse_cors_origins_normalizes_and_rejects_unsafe_values() {
        let parsed = parse_cors_origins(
            "https://APP.Example.com:443/, https://staging.example.com:8443, https://app.example.com, http://192.168.1.10:5173/",
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![
                "https://app.example.com",
                "https://staging.example.com:8443",
                "http://192.168.1.10:5173",
            ]
        );

        for bad in [
            "*",
            "https://*.example.com",
            "https://app.example.com/subpath",
            "https://app.example.com?a=1",
            "https://app.example.com#frag",
            "https://user:pass@app.example.com",
            "ftp://app.example.com",
            "not-a-url",
        ] {
            assert!(
                parse_cors_origins(bad).is_err(),
                "expected \"{bad}\" to be rejected"
            );
        }
    }

    #[tokio::test]
    async fn explicit_cors_origins_allow_separate_origin_spa_without_credentials() {
        let store = homestead_core::Store::open_in_memory().unwrap();
        let hub = Arc::new(
            Hub::new(
                store,
                Config {
                    origin: "https://api.example.com".into(),
                    setup_code: None,
                    sandbox: None,
                    local_key: None,
                },
            )
            .unwrap(),
        );
        hub.set_cors_origins(vec!["https://app.example.com:443/".into()])
            .unwrap();
        let app = router_shared(hub);

        // 1. Preflight OPTIONS from allowlisted origin succeeds without Allow-Credentials.
        let preflight = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("OPTIONS")
                    .uri("/v1/auth:signInWithPassword")
                    .header(header::ORIGIN, "https://app.example.com")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            preflight
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("https://app.example.com")
        );
        assert!(preflight
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .is_none());
        assert_eq!(
            preflight
                .headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Origin")
        );

        // 2. Actual GET from allowlisted origin gets ACAO + Vary: Origin (never credentials).
        let allowed_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/auth/config")
                    .header(header::ORIGIN, "https://app.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed_get.status(), StatusCode::OK);
        assert_eq!(
            allowed_get
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .and_then(|v| v.to_str().ok()),
            Some("https://app.example.com")
        );
        assert!(allowed_get
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
            .is_none());

        // 3. Unlisted origin receives no Access-Control-Allow-Origin header.
        let denied_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/v1/auth/config")
                    .header(header::ORIGIN, "https://evil.example.com")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(denied_get
            .headers()
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none());
    }
}

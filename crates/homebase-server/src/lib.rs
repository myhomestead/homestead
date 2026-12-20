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
#[cfg(feature = "apps")]
pub mod bundler;
pub mod cloudflare;
pub mod expand;
pub mod frontdoor;
pub use homestead_core::examples;
pub mod frontdoor_api;
pub mod frontdoor_policy;
pub mod hooks_api;
pub mod hooks_runtime;
pub mod hosts;
pub mod lan;
pub mod library;
pub mod mcp;
pub mod oauth;
pub mod openapi;
pub mod ops;
pub mod pages;
pub mod pairing;
pub mod permissions;
pub mod preprocess;
pub mod proposals;
#[cfg(feature = "apps")]
pub mod registry;
#[cfg(feature = "apps")]
pub mod runtime;
#[cfg(feature = "apps")]
pub mod sandboxes;
pub mod serve;
#[cfg(feature = "apps")]
pub mod surfaces;
pub mod sync;
pub mod tailscale;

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
pub use auth::{Config, Hub};
pub use library::{
    Homebase, HomebaseBuilder, HomebaseConfig, HomebaseHandle, LocalActionContext,
    LocalActionHandler, LocalActionSpec, LocalAfterChangeHook, LocalBeforeHook, LocalHookContext,
    McpExtension, RecordEvent,
};

pub type AppState = Arc<Hub>;

/// Bundles arrive as base64 JSON, about a third bigger than their files.
const BUNDLE_BODY_LIMIT: usize = homestead_core::app::MAX_BUNDLE_BYTES * 3 / 2;

/// Builds the API. Inside a Tokio runtime it also starts the app runtime's
/// run queue and scheduler.
pub fn router(hub: Hub) -> Router {
    router_shared(Arc::new(hub))
}

/// Like [`router`], for a hub that's already shared.
pub fn router_shared(hub: Arc<Hub>) -> Router {
    hub.set_shared();
    let has_apps = hub.has_apps();
    if tokio::runtime::Handle::try_current().is_ok() {
        #[cfg(feature = "apps")]
        if has_apps {
            runtime::start(hub.clone());
        }
        backups::start(hub.clone());
        hooks_runtime::start(hub.clone());
        let startup_hooks = hub.extensions.take_startup_hooks();
        if !startup_hooks.is_empty() {
            let hb = HomebaseHandle { hub: hub.clone() };
            for sh in startup_hooks {
                tokio::spawn(sh(hb.clone()));
            }
        }
    }
    let mut r = Router::new()
        .route("/v1/capabilities", get(capabilities))
        .route(
            "/v1/homestead",
            get(auth::get_homestead).patch(auth::update_homestead),
        )
        .route(
            "/v1/homestead/onboarding-events",
            get(auth::onboarding_events),
        )
        .route("/v1/homestead/nav", get(auth::nav))
        .route("/v1/homestead/stats", get(auth::stats))
        .route("/v1/homestead:seedSampleData", post(auth::seed_sample_data))
        .route("/v1/homestead:clearSampleData", post(auth::clear_sample_data))
        .route("/v1/homestead/mesh", get(homestead_mesh))
        .route("/v1/homestead/backend-prompt", get(homestead_backend_prompt))
        .route(
            "/v1/homestead/front-door",
            get(frontdoor_api::get).patch(frontdoor_api::update_policy),
        )
        .route(
            "/v1/homestead/front-door:unlockRemoteAdmin",
            post(frontdoor_api::unlock_remote_admin),
        )
        .route(
            "/v1/homestead/front-door:setUp",
            post(frontdoor_api::set_up),
        )
        .route(
            "/v1/homestead/front-door:checkToken",
            post(frontdoor_api::check_token),
        )
        .route(
            "/v1/homestead/front-door:listZones",
            post(frontdoor_api::check_token),
        )
        .route(
            "/v1/homestead/front-door:test",
            post(frontdoor_api::test_connection),
        )
        .route(
            "/v1/homestead/front-door:remove",
            post(frontdoor_api::remove),
        )
        .route("/v1/homestead/tailscale", get(tailscale::get))
        .route(
            "/v1/homestead/tailscale:enable",
            post(tailscale::enable),
        )
        .route(
            "/v1/homestead/tailscale:disable",
            post(tailscale::disable),
        )
        .route(
            "/v1/device-pairings",
            get(pairing::list).post(pairing::create),
        )
        .route("/v1/device-pairings/{id}", post(pairing::method))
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
        .route("/v1/homestead/ai-models", get(ai::list_models))
        .route("/v1/homestead/ai-settings:test", post(ai::test_settings))
        .route("/v1/ai/capabilities", get(ai::get_capabilities))
        .route("/v1/ai:generate", post(ai::post_generate))
        .route("/v1/search", get(search_records))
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
        .route("/v1/invocations", get(hooks_api::list_invocations))
        .route(
            "/v1/invocations/{id}",
            get(hooks_api::get_invocation).post(hooks_api::invocation_method),
        )
        .route(
            "/v1/links",
            get(list_links).post(create_link).delete(delete_link),
        )
        .route("/v1/types", get(list_types).post(create_type))
        .route(
            "/v1/types/{name}",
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
        .route("/v1/homestead:connectCode", get(auth::connect_code))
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
                .layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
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
        .route("/v1/superusers/{id}", delete(auth_v2::delete_superuser))
        .route("/v1/apps", get(auth::list_apps).post(auth::create_app))
        .route(
            "/v1/apps/{id}/ai-policy",
            get(ai::get_app_policy).patch(ai::patch_app_policy),
        )
        .route(
            "/v1/apps/{id}",
            get(auth::get_app)
                .delete(auth::delete_app)
                .post(auth::app_method),
        )
        .route(
            "/v1/invites",
            get(auth::list_invites).post(auth::create_invite),
        )
        .route(
            "/v1/invites/{id}",
            delete(auth::revoke_invite).post(auth::invite_method),
        )
        .route("/v1/people/{person}/devices", get(auth::list_devices))
        .route(
            "/v1/people/{person}/devices/{id}",
            delete(auth::remove_device),
        )
        .route("/v1/people/{person}/passkeys", get(auth::list_passkeys))
        .route(
            "/v1/people/{person}/passkeys/{id}",
            delete(auth::delete_passkey),
        );

    #[cfg(feature = "apps")]
    if has_apps {
        r = r
            .route(
                "/v1/homestead/app-storage-settings",
                get(auth::get_app_storage_settings).patch(auth::set_app_storage_settings),
            )
            .route("/v1/examples", get(auth::list_examples))
            .route("/v1/registry", get(registry::list))
            .route("/v1/registry/{id}", post(registry::method))
            .route(
                "/v1/homestead/registry-settings",
                get(registry::get_settings).patch(registry::set_settings),
            )
            .route("/v1/shares", get(surfaces::list))
            .route(
                "/v1/shares/{id}",
                get(surfaces::get)
                    .delete(surfaces::revoke)
                    .post(surfaces::method),
            )
            .route("/i/{invite}", get(surfaces::landing))
            .route(
                "/v1/sandboxes",
                get(sandboxes::list).post(sandboxes::create),
            )
            .route(
                "/v1/sandboxes/{id}",
                delete(sandboxes::delete).post(sandboxes::method),
            )
            .route(
                "/sandboxes/{id}/{*rest}",
                axum::routing::any(sandboxes::proxy),
            )
            .route(
                "/v1/apps/local-discovered",
                get(auth::list_local_discovered_apps),
            )
            .route(
                "/v1/apps:install",
                post(auth::install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
            )
            .route("/v1/apps:installExample", post(auth::install_example))
            .route(
                "/v1/apps:previewInstall",
                post(auth::preview_install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
            )
            .route("/v1/apps/{id}/versions", get(auth::list_app_versions))
            .route("/v1/apps/{id}/runs", get(auth::list_app_runs))
            .route(
                "/v1/apps/{id}/state",
                get(auth::get_app_state).patch(auth::patch_app_state),
            );
    }

    r = r
        .route("/v1/{collection}", get(list).post(create))
        .route(
            "/v1/{collection}/{id}",
            get(get_one)
                .patch(update)
                .delete(delete_one)
                .post(custom_method),
        )
        .route("/v1/{collection}/{id}/revisions", get(list_revisions))
        .route(
            "/v1/{collection}/{id}/grants",
            get(permissions::list_record_grants),
        )
        .fallback(pages::fallback);

    #[cfg(feature = "apps")]
    if has_apps {
        r = r.layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            sandboxes::route_preview_hosts,
        ));
    }
    #[cfg(not(feature = "apps"))]
    let _ = has_apps;

    let mut app = r.with_state(hub.clone());
    let ext_factories = hub.extensions.take_router_factories();
    if !ext_factories.is_empty() {
        let hb = HomebaseHandle { hub: hub.clone() };
        for rf in ext_factories {
            app = app.merge(rf(hb.clone()));
        }
    }
    if let Some(hf) = hub.extensions.host_fallback() {
        let hb = HomebaseHandle { hub: hub.clone() };
        app = app.fallback_service(hf(hb));
    }

    app.layer(axum::middleware::from_fn_with_state(
        hub.clone(),
        frontdoor_policy::enforce,
    ))
    .layer(axum::middleware::from_fn_with_state(
        hub.clone(),
        cors_middleware,
    ))
    .layer(axum::middleware::from_fn_with_state(
        hub.clone(),
        mark_peer,
    ))
}

async fn capabilities(State(hub): State<AppState>) -> ApiResult {
    let edition = hub.edition();
    let has_apps = hub.has_apps();
    let mut features = json!({
        "apps": has_apps,
        "registry": has_apps,
        "surfaces": has_apps,
        "sandboxes": has_apps,
        "openapi": true,
        "mcp": true,
        "ai": true,
        "remote_control": true,
    });
    if let Some(map) = features.as_object_mut() {
        for (k, v) in hub.extensions.capabilities_snapshot() {
            map.insert(k, json!(v));
        }
    }
    ok_json(json!({
        "edition": edition.as_str(),
        "features": features,
    }))
}

const CORS_ALLOW_METHODS: &str = "GET, POST, PATCH, DELETE, OPTIONS";
const CORS_ALLOW_HEADERS: &str =
    "Authorization, Content-Type, If-Match, X-Homestead-Schema-Version";
const CORS_EXPOSE_HEADERS: &str = "ETag, Location";

fn cors_allowed_origin(hub: &Hub, path: &str, origin: &str) -> Option<HeaderValue> {
    let norm = homestead_core::oauth::normalize_origin(origin)?;
    let is_oauth_public = path.starts_with("/.well-known/")
        || matches!(path, "/oauth/register" | "/oauth/token" | "/oauth/revoke");
    let allowed = if is_oauth_public {
        homestead_core::oauth::is_loopback_origin(&norm) || norm.starts_with("https://")
    } else if path.starts_with("/v1/") {
        homestead_core::oauth::is_loopback_origin(&norm)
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

/// Bearer-only CORS for external Client SDKs (loopback dev origins and
/// approved OAuth client origins). Never sets `Access-Control-Allow-Credentials`,
/// so browser cookies are never accepted cross-origin.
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
/// enforces TLS SNI and local/LAN `Host` allowlisting, and replaces spoofable
/// provenance headers (`X-Homestead-Peer`, `X-Homestead-Client-Ip`,
/// `X-Homestead-Via-Front-Door`, `X-Homestead-Via-Tailscale`) with server truth.
async fn mark_peer(
    State(hub): State<AppState>,
    mut req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    req.headers_mut().remove("x-homestead-peer");
    req.headers_mut().remove("x-homestead-client-ip");
    req.headers_mut().remove("x-homestead-via-front-door");
    req.headers_mut().remove("x-homestead-via-tailscale");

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
    //    before any policy or Axum route matching runs.
    if crate::hosts::has_encoded_path_delimiter(req.uri().path()) {
        return (
            StatusCode::BAD_REQUEST,
            "Encoded path delimiters are not allowed",
        )
            .into_response();
    }

    // 3. Enforce TLS SNI == HTTP Host on front-door TLS connections (RFC 9110 §15.5.21).
    if let Some(expected_sni) = req
        .extensions()
        .get::<frontdoor::FrontDoorSni>()
        .map(|s| s.0.clone())
    {
        let req_host = canonical_host
            .as_deref()
            .and_then(crate::hosts::strip_port)
            .unwrap_or_default();
        if req_host.is_empty() || req_host != expected_sni {
            return (
                StatusCode::MISDIRECTED_REQUEST,
                "Host header does not match TLS server name",
            )
                .into_response();
        }
    }

    // 4. Stamp trusted transport provenance. Through the front door or Tailscale
    //    proxy is never "this computer" (`loopback`).
    let front_door_ip = req
        .extensions()
        .get::<frontdoor::FrontDoorClient>()
        .map(|c| c.0.clone());
    let via_front_door = front_door_ip.is_some();
    if via_front_door {
        req.headers_mut()
            .insert("x-homestead-via-front-door", HeaderValue::from_static("1"));
    }
    let tailscale_client = req
        .extensions()
        .get::<tailscale::TailscaleClient>()
        .map(|c| c.0.clone());
    let via_tailscale = !via_front_door && tailscale_client.is_some();
    if via_tailscale {
        req.headers_mut()
            .insert("x-homestead-via-tailscale", HeaderValue::from_static("1"));
    }

    let connect_ip = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|c| c.0);

    // 5. Enforce strict local/LAN `Host` allowlisting against DNS rebinding attacks.
    //    (Real TCP HTTP/1.1 requests missing `Host` are already rejected by hyper.)
    if !via_front_door && !via_tailscale {
        if let Some(h) = canonical_host.as_deref() {
            if !crate::hosts::allowed_local_host(&hub, h) {
                return (
                    StatusCode::MISDIRECTED_REQUEST,
                    "Host header is not allowed for this Homestead",
                )
                    .into_response();
            }
        }
    }

    let loopback =
        !via_front_door && !via_tailscale && connect_ip.is_some_and(|c| c.ip().is_loopback());
    if loopback {
        req.headers_mut()
            .insert("x-homestead-peer", HeaderValue::from_static("loopback"));
    }
    let ip_bucket = front_door_ip
        .as_deref()
        .and_then(client_ip_bucket)
        .or_else(|| {
            tailscale_client.as_deref().map(|raw| {
                client_ip_bucket(raw).unwrap_or_else(|| raw.to_string())
            })
        })
        .or_else(|| connect_ip.and_then(|c| client_ip_bucket(&c.to_string())));
    if let Some(bucket) = ip_bucket {
        if let Ok(val) = HeaderValue::from_str(&bucket) {
            req.headers_mut().insert("x-homestead-client-ip", val);
        }
    }
    let mut res = next.run(req).await;
    if via_front_door || via_tailscale {
        res.headers_mut().insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    res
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

pub(crate) fn parse_json(body: &[u8]) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|e| {
        ApiError(Error::invalid(format!(
            "request body is not valid JSON: {e}"
        )))
    })
}

pub(crate) fn ok_json(value: impl serde::Serialize) -> ApiResult {
    Ok(Json(value).into_response())
}

#[derive(Deserialize, Default)]
struct SearchQuery {
    q: Option<String>,
    collection: Option<String>,
    max_page_size: Option<usize>,
}

async fn search_records(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<SearchQuery>,
) -> ApiResult {
    let query = q.q.as_deref().unwrap_or("").trim();
    if query.is_empty() {
        return ok_json(json!({ "results": [] }));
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
    let limit = q
        .max_page_size
        .unwrap_or(homestead_core::search::DEFAULT_SEARCH_LIMIT);
    let results = hub
        .store
        .search(&who, query, collections.as_deref(), limit)?;
    ok_json(json!({ "results": results }))
}

async fn homestead_mesh(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let collections = hub.store.collections()?;
    let manifests = hub.store.installed_manifests()?;
    let connections = hub.store.agent_connections(None)?;

    let mut coll_nodes = Vec::with_capacity(collections.len());
    for c in &collections {
        let count = hub.store.count(&c.name).unwrap_or(0);
        let readers_writers: Vec<Value> = manifests
            .iter()
            .filter_map(|m| {
                let matching: Vec<&str> = m
                    .permissions
                    .iter()
                    .filter_map(|p| {
                        let (scope_coll, mode) = p.split_once(':')?;
                        if scope_coll == "*" || scope_coll == c.name {
                            Some(mode)
                        } else {
                            None
                        }
                    })
                    .collect();
                if matching.is_empty() {
                    return None;
                }
                Some(json!({
                    "app_id": m.id,
                    "display_name": m.display_name,
                    "modes": matching,
                }))
            })
            .collect();
        let agents: Vec<Value> = connections
            .iter()
            .filter(|conn| conn.kind == "agent")
            .filter_map(|conn| {
                let write_key = format!("{}:write", c.name);
                let read_key = format!("{}:read", c.name);
                let level = if conn.write_scopes.iter().any(|s| s == &write_key) {
                    "write"
                } else if conn.read_scopes.iter().any(|s| s == &read_key) {
                    "read"
                } else {
                    return None;
                };
                Some(json!({
                    "id": conn.id,
                    "client_name": conn.client_name,
                    "level": level,
                }))
            })
            .collect();
        coll_nodes.push(json!({
            "name": c.name,
            "type_name": c.type_name,
            "description": c.description,
            "field_count": c.fields.len(),
            "record_count": count,
            "apps": readers_writers,
            "agents": agents,
        }));
    }

    let app_nodes: Vec<Value> = manifests
        .iter()
        .map(|m| {
            let triggers: Vec<Value> = m
                .handlers
                .iter()
                .flat_map(|h| {
                    h.triggers.iter().map(move |t| {
                        json!({
                            "handler": h.id,
                            "collection": t.collection,
                            "on": t.on,
                        })
                    })
                })
                .collect();
            json!({
                "id": m.id,
                "display_name": m.display_name,
                "version": m.version,
                "permissions": m.permissions,
                "triggers": triggers,
            })
        })
        .collect();

    ok_json(json!({
        "collections": coll_nodes,
        "apps": app_nodes,
        "agent_connections": connections,
    }))
}

async fn homestead_backend_prompt(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let name = hub
        .store
        .setting("homestead_name")?
        .unwrap_or_else(|| "My Homestead".into());
    let origin = hub.origin();
    let collections = hub.store.collections()?;
    let manifests = hub.store.installed_manifests()?;

    let mut md = format!(
        "# Homestead Personal Backend Context ({name})\n\n\
         Build against my private Homestead server instead of spinning up a separate database, auth system, or cloud hosting.\n\n\
         - **Homestead URL:** `{origin}`\n\
         - **MCP Server:** `{origin}/mcp`\n\
         - **Web SDK:** `/_homestead/sdk.js` (TypeScript types at `{origin}/_homestead/homestead.d.ts`, shared UI kit at `/_homestead/ui.css`)\n\
         - **Deploy CLI:** `homestead new <app-id> --template react` (or default vanilla JS), `homestead dev`, `homestead deploy`\n\n\
         ## Existing Household Collections\n"
    );
    for c in &collections {
        let fields: Vec<String> = c
            .fields
            .iter()
            .map(|f| {
                let req = if f.required { "*" } else { "" };
                format!("{}{req}", f.name)
            })
            .collect();
        md.push_str(&format!(
            "- **`{}`** (`{}`): {} — fields: {}\n",
            c.name,
            c.type_name,
            if c.description.is_empty() {
                "Household collection"
            } else {
                &c.description
            },
            fields.join(", ")
        ));
    }
    if !manifests.is_empty() {
        md.push_str("\n## Installed Apps\n");
        for m in &manifests {
            md.push_str(&format!(
                "- **{}** (`{}` v{}): scopes [{}]\n",
                m.display_name,
                m.id,
                m.version,
                m.permissions.join(", ")
            ));
        }
    }
    md.push_str(
        "\n## Key Conventions\n\
         1. Reuse existing collections above when possible, or declare new `collections` in `manifest.json` (never hardcode external API keys or cloud databases).\n\
         2. Bundled apps run on isolated zero-network origins and use `homestead.ai` for vision/classification/extraction.\n\
         3. Connect via MCP (`describe_homestead`, `create_sandbox`, `sandbox_install`, `validate_app`) or deploy with `homestead deploy`.\n",
    );

    ok_json(json!({
        "homestead": name,
        "origin": origin,
        "mcp_url": format!("{origin}/mcp"),
        "typescript_url": format!("{origin}/_homestead/homestead.d.ts"),
        "prompt": md,
    }))
}

async fn list_types(State(hub): State<AppState>, Auth(_): Auth) -> ApiResult {
    ok_json(json!({ "results": hub.store.collections_for_edition(hub.edition())? }))
}

async fn list_types_typescript(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    let collections = match &who {
        homestead_core::Principal::App { id, .. } => {
            pages::app_typescript_collections(&hub, id)?
        }
        _ => hub.store.collections_for_edition(hub.edition())?,
    };
    let mut res = (StatusCode::OK, pages::sdk_typescript(&collections)).into_response();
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
            if hub.edition().has_apps() {
                crate::pages::refresh_all_app_ide_files(&hub);
            }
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
            if hub.edition().has_apps() {
                crate::pages::refresh_all_app_ide_files(&hub);
            }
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
    let decision = hub.store.evaluate_schema_policy(&who, true);
    match decision {
        homestead_core::Decision::Allow => {
            hub.store.delete_collection_force(&name, q.force)?;
            hub.store
                .log_auth(&who.path(), "type.delete", &format!("types/{name}"))?;
            if hub.edition().has_apps() {
                crate::pages::refresh_all_app_ide_files(&hub);
            }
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

async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(collection): Path<String>,
    Query(q): Query<ListQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
    let expand_specs = match q.expand.as_deref() {
        Some(raw) if !raw.trim().is_empty() => expand::parse_expand_str(raw)?,
        _ => Vec::new(),
    };
    let result = ops::list_with_version(
        &hub,
        &who,
        &collection,
        ListParams {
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
}

#[derive(Deserialize, Default)]
struct CreateQuery {
    id: Option<String>,
    expand: Option<String>,
}

/// `POST /v1/{collection}` creates a record, or runs a collection-level
/// custom method such as `sessions:startPasskeySignIn`.
async fn create(
    State(hub): State<AppState>,
    Path(collection): Path<String>,
    Query(q): Query<CreateQuery>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    if let Some((coll, method)) = collection.split_once(':') {
        if method == "batchGet" {
            return batch_get(&hub, &headers, coll, q.expand.as_deref(), body);
        }
        if let Some(local) = hub.extensions.find_local_action(
            homestead_core::ActionScope::Collection,
            Some(coll),
            method,
        ) {
            let who = auth::require(&hub, &headers)?;
            let actor = auth::actor_from_headers(&hub, &headers, &who)?;
            return match library::invoke_local_action(&hub, &who, &actor, &local, None, body)
                .await?
            {
                proposals::MutationOutcome::Immediate(val) => ok_json(val),
                proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
            };
        }
        if let Ok(action) =
            hub.store
                .find_action(homestead_core::ActionScope::Collection, Some(coll), method)
        {
            let who = auth::require(&hub, &headers)?;
            let actor = auth::actor_from_headers(&hub, &headers, &who)?;
            return match actions_api::invoke_action(&hub, &who, &actor, &action, None, body).await?
            {
                proposals::MutationOutcome::Immediate(val) => ok_json(val),
                proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
            };
        }
        return auth::collection_method(&hub, &headers, coll, method, body);
    }
    let who = auth::require(&hub, &headers)?;
    let _schema_ver = schema_version(&headers)?;
    if collection == "users" {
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
    match ops::create_or_propose(&hub, &who, Some(&actor), &collection, q.id.as_deref(), body)
        .await?
    {
        proposals::MutationOutcome::Immediate(res) => Ok(resource_response(&res)),
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

const MAX_BATCH_GET: usize = 100;

/// AEP-231 batch get: `POST /v1/{collection}:batchGet` with `{"paths": [...], "expand"?: ...}`.
fn batch_get(
    hub: &Hub,
    headers: &HeaderMap,
    collection: &str,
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
    let mut results = Vec::with_capacity(paths.len());
    for entry in paths {
        let Some(raw) = entry.as_str() else {
            return Err(ApiError(Error::invalid("every path must be a string")));
        };
        let id = if let Some((c, id)) = raw.split_once('/') {
            if c != collection || id.is_empty() || id.contains('/') {
                return Err(ApiError(Error::invalid(format!(
                    "path \"{raw}\" does not belong to collection \"{collection}\""
                ))));
            }
            id
        } else {
            if raw.is_empty() {
                return Err(ApiError(Error::invalid("path must not be empty")));
            }
            raw
        };
        let rec = ops::visible_with_version(hub, &who, collection, id, Access::Read, schema_ver)?;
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

async fn get_one(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
    Ok(resource_response(&ops::visible_with_version(
        &hub,
        &who,
        &collection,
        &id,
        Access::Read,
        schema_ver,
    )?))
}

async fn update(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let _schema_ver = schema_version(&headers)?;
    let patch = parse_json(&body)?;
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    match ops::update_or_propose(
        &hub,
        &who,
        Some(&actor),
        &collection,
        &id,
        patch,
        if_match(&headers).as_deref(),
    )
    .await?
    {
        proposals::MutationOutcome::Immediate(res) => {
            if collection == "users"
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

async fn delete_one(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let _schema_ver = schema_version(&headers)?;
    let actor = auth::actor_from_headers(&hub, &headers, &who)?;
    match ops::delete_or_propose(
        &hub,
        &who,
        Some(&actor),
        &collection,
        &id,
        if_match(&headers).as_deref(),
    )
    .await?
    {
        proposals::MutationOutcome::Immediate(res) => {
            if collection == "users" {
                let _ = hub
                    .store
                    .revoke_principal_sessions(&res.path(), &who.path());
            }
            Ok(resource_response(&res))
        }
        proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
    }
}

/// Custom methods (AEP-136) arrive as `POST /v1/{collection}/{id}:{method}`.
async fn custom_method(
    State(hub): State<AppState>,
    Path((collection, id_method)): Path<(String, String)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST {collection}/{id_method} needs a method, such as {id_method}:undelete"
        ))));
    };
    let who = auth::require(&hub, &headers)?;
    let body = parse_json(&body)?;
    match (collection.as_str(), method) {
        (_, "undelete") => {
            let _schema_ver = schema_version(&headers)?;
            match ops::undelete_or_propose(
                &hub,
                &who,
                None,
                &collection,
                id,
                if_match(&headers).as_deref(),
            )? {
                proposals::MutationOutcome::Immediate(res) => Ok(resource_response(&res)),
                proposals::MutationOutcome::Pending(op) => Ok(proposals::accepted_operation(&op)),
            }
        }
        ("people", m) => auth::person_method(&hub, &who, id, m, body),
        ("users", m) => match auth_v2::user_custom_method(&hub, &who, id, m, &body) {
            Some(res) => res,
            None => Err(ApiError(Error::NotFound(format!(
                "no method named \"{m}\""
            )))),
        },
        (_, other) => {
            if let Some(local) = hub.extensions.find_local_action(
                homestead_core::ActionScope::Record,
                Some(&collection),
                other,
            ) {
                let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                return match library::invoke_local_action(
                    &hub,
                    &who,
                    &actor,
                    &local,
                    Some(id),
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
                Some(&collection),
                other,
            ) {
                let actor = auth::actor_from_headers(&hub, &headers, &who)?;
                return match actions_api::invoke_action(
                    &hub,
                    &who,
                    &actor,
                    &action,
                    Some(id),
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

async fn list_revisions(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
    let revisions = ops::revisions_with_version(&hub, &who, &collection, &id, schema_ver)?;
    Ok(Json(json!({ "results": revisions })).into_response())
}

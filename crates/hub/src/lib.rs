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

pub mod agent_tasks;
pub mod ai;
pub mod auth;
pub mod backups;
pub mod blobs;
pub mod bundler;
pub mod cloudflare;
pub mod digitalocean;
pub mod frontdoor;
pub use homestead_core::examples;
pub mod appclients;
pub mod frontdoor_api;
pub mod frontdoor_mtls;
pub mod frontdoor_policy;
pub mod harnesses;
pub mod hosts;
pub mod lan;
pub mod lan_https;
pub mod mcp;
pub mod oauth;
pub mod openai_siwc;
pub mod ops;
pub mod pages;
pub mod pairing;
pub mod pipelines;
pub mod preprocess;
pub mod proposals;
pub mod registry;
pub mod runtime;
pub mod sandboxes;
pub mod serve;
pub mod source_oauth;
pub mod source_runtime;
pub mod steward;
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
    if tokio::runtime::Handle::try_current().is_ok() {
        runtime::start(hub.clone());
        steward::start(hub.clone());
        backups::start(hub.clone());
        pipelines::start(hub.clone());
    }
    Router::new()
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
        .route("/v1/homestead:runSteward", post(steward::run_now))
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
            "/v1/homestead/front-door:test",
            post(frontdoor_api::test_connection),
        )
        .route(
            "/v1/homestead/front-door:remove",
            post(frontdoor_api::remove),
        )
        .route(
            "/v1/homestead/front-door/client-certs",
            get(frontdoor_mtls::list_client_certs),
        )
        .route(
            "/v1/homestead/front-door/client-certs/{id}",
            delete(frontdoor_mtls::revoke_client_cert),
        )
        .route(
            "/v1/sessions/current:issueClientCert",
            post(frontdoor_mtls::issue_client_cert),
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
        .route("/v1/homestead/lan-https", get(lan_https::get))
        .route("/v1/homestead/lan-https:setUp", post(lan_https::set_up))
        .route(
            "/v1/homestead/lan-https:test",
            post(lan_https::test_connection),
        )
        .route(
            "/v1/homestead/lan-https:disable",
            post(lan_https::disable),
        )
        .route("/v1/homestead/lan-https/ca.crt", get(lan_https::ca_cert))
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
            "/v1/homestead/backup-settings",
            get(backups::get_settings).patch(backups::set_settings),
        )
        .route(
            "/v1/homestead/app-storage-settings",
            get(auth::get_app_storage_settings).patch(auth::set_app_storage_settings),
        )
        .route("/v1/backups", get(backups::list))
        .route("/v1/changes", get(sync::changes))
        .route("/v1/access-log", get(sync::access_log))
        .route("/v1/backups/{name}", get(backups::download))
        .route(
            "/v1/homestead/steward-settings",
            get(steward::get_settings).patch(steward::set_settings),
        )
        .route("/v1/homestead/steward-models", get(steward::list_models))
        .route(
            "/v1/homestead/ai-settings",
            get(ai::get_settings).patch(ai::patch_settings),
        )
        .route("/v1/homestead/ai-models", get(ai::list_models))
        .route("/v1/homestead/ai-settings:test", post(ai::test_settings))
        .route(
            "/v1/homestead/ai-settings/openai-signin",
            get(openai_siwc::get_status),
        )
        .route(
            "/v1/homestead/ai-settings/openai-signin:start",
            post(openai_siwc::start_signin),
        )
        .route(
            "/v1/homestead/ai-settings/openai-signin:select",
            post(openai_siwc::select_profile),
        )
        .route(
            "/v1/homestead/ai-settings/openai-signin:signOut",
            post(openai_siwc::sign_out),
        )
        .route(
            "/v1/homestead/ai-settings/cloud-models",
            get(openai_siwc::cloud_models),
        )
        .route("/v1/ai/capabilities", get(ai::get_capabilities))
        .route("/v1/ai:generate", post(ai::post_generate))
        .route("/v1/types", get(list_types).post(create_type))
        .route("/v1/types:typescript", get(list_types_typescript))
        .route(
            "/v1/bindings",
            get(auth::list_bindings).post(auth::upsert_binding),
        )
        .route("/v1/bindings/{id}", delete(auth::delete_binding))
        .route("/v1/examples", get(auth::list_examples))
        .route("/v1/registry", get(registry::list))
        .route("/v1/registry/{id}", post(registry::method))
        .route(
            "/v1/homestead/registry-settings",
            get(registry::get_settings).patch(registry::set_settings),
        )
        .route("/v1/auth-events", get(auth::list_auth_events))
        .route(
            "/v1/blobs",
            get(blobs::list)
                .post(blobs::upload)
                .layer(DefaultBodyLimit::max(homestead_core::blob::MAX_BLOB_BYTES)),
        )
        .route("/v1/blobs:mergeToPdf", post(blobs::merge_to_pdf))
        .route("/v1/blobs:splitPdf", post(blobs::split_pdf))
        .route("/v1/blobs:exportZip", post(blobs::export_zip))
        .route(
            "/v1/blobs/{id}",
            get(blobs::get).post(blobs::method).delete(blobs::delete),
        )
        .route("/v1/sources", get(pipelines::list_sources))
        .route("/v1/sources/examples", get(pipelines::list_source_examples))
        .route(
            "/v1/sources:previewInstall",
            post(pipelines::preview_source_install).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/sources:install",
            post(pipelines::install_source).layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/sources:installExample",
            post(pipelines::install_source_example),
        )
        .route(
            "/v1/sources/{id}",
            get(pipelines::get_source).post(pipelines::source_action),
        )
        .route(
            "/v1/pipelines",
            get(pipelines::list_pipelines).post(pipelines::create_pipeline),
        )
        .route(
            "/v1/pipelines/{id}",
            get(pipelines::get_pipeline)
                .patch(pipelines::update_pipeline)
                .delete(pipelines::delete_pipeline)
                .post(pipelines::pipeline_action),
        )
        .route(
            "/v1/pipelines/{id}/secrets",
            axum::routing::patch(pipelines::patch_pipeline_secrets),
        )
        .route(
            "/v1/pipelines/{id}/oauth-status",
            get(source_oauth::get_oauth_status),
        )
        .route(
            "/v1/pipelines/{id}/runs",
            get(pipelines::list_pipeline_runs),
        )
        .route(
            "/v1/pipelines/{id}/runs/{run_id}",
            post(pipelines::pipeline_run_action),
        )
        .route(
            "/v1/pipelines/{id}/items",
            get(pipelines::list_pipeline_items),
        )
        .route(
            "/v1/ingest/{id}",
            post(pipelines::receive_webhook)
                .layer(DefaultBodyLimit::max(homestead_core::ingest::MAX_WEBHOOK_BODY_BYTES)),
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
        .route("/oauth/token", post(oauth::token))
        .route("/oauth/revoke", post(oauth::revoke))
        .route(
            "/v1/oauth-requests/{id}",
            get(oauth::get_request).post(oauth::decide),
        )
        .route("/v1/app-approvals", get(appclients::list))
        .route("/v1/homestead:connectCode", get(appclients::connect_code))
        .route("/v1/app-approvals/{key}", post(appclients::decide))
        .route("/v1/agent-connections", get(oauth::list_connections))
        .route(
            "/v1/agent-connections/{id}",
            delete(oauth::delete_connection),
        )
        .route(
            "/v1/homestead/agent-harnesses",
            get(harnesses::get_harnesses).patch(harnesses::patch_harnesses),
        )
        .route(
            "/v1/agent-runs",
            get(harnesses::list_runs).post(harnesses::start_run),
        )
        .route(
            "/v1/agent-runs/{id}",
            get(harnesses::get_run).post(harnesses::run_method),
        )
        .route("/v1/agent-runs/{id}/stream", get(harnesses::stream_run))
        .route(
            "/v1/agent-tasks",
            get(agent_tasks::list).post(agent_tasks::create),
        )
        .route("/v1/agent-tasks/{id}", post(agent_tasks::method))
        .route(
            "/mcp",
            post(mcp::handle)
                .get(mcp::handle_get)
                .delete(mcp::handle_delete)
                .layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/sandboxes",
            get(sandboxes::list).post(sandboxes::create),
        )
        .route(
            "/v1/sandboxes/{id}",
            delete(sandboxes::delete).post(sandboxes::method),
        )
        .route(
            "/v1/proposals",
            get(proposals::list)
                .post(proposals::create)
                .layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/proposals/{id}",
            get(proposals::get)
                .patch(proposals::amend)
                .post(proposals::method)
                .layer(DefaultBodyLimit::max(BUNDLE_BODY_LIMIT)),
        )
        .route(
            "/v1/types/{collection}/history",
            get(proposals::collection_history),
        )
        .route(
            "/sandboxes/{id}/{*rest}",
            axum::routing::any(sandboxes::proxy),
        )
        .route("/v1/sessions/{id}", get(auth::get_session))
        .route("/v1/apps", get(auth::list_apps).post(auth::create_app))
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
        )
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
        )
        .route("/v1/{collection}", get(list).post(create))
        .route(
            "/v1/{collection}/{id}",
            get(get_one)
                .patch(update)
                .delete(delete_one)
                .post(custom_method),
        )
        .route("/v1/{collection}/{id}/revisions", get(list_revisions))
        .fallback(pages::fallback)
        .layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            sandboxes::route_preview_hosts,
        ))
        .layer(axum::middleware::from_fn_with_state(
            hub.clone(),
            frontdoor_policy::enforce,
        ))
        .layer(axum::middleware::from_fn(mark_peer))
        .with_state(hub)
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

/// Replaces any `X-Homestead-Peer` and `X-Homestead-Client-Ip` headers a client
/// sent with the truth: `loopback` when the connection comes from this computer,
/// and the trusted remote IP bucket for rate limiting.
async fn mark_peer(mut req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    req.headers_mut().remove("x-homestead-peer");
    req.headers_mut().remove("x-homestead-client-ip");
    req.headers_mut().remove("x-homestead-via-front-door");
    // Enforce TLS SNI == HTTP Host on front-door TLS connections (RFC 9110 §15.5.21).
    if let Some(expected_sni) = req
        .extensions()
        .get::<frontdoor::FrontDoorSni>()
        .map(|s| s.0.clone())
    {
        let raw_host = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .or_else(|| req.uri().authority().map(|a| a.as_str()))
            .unwrap_or("")
            .trim();
        let req_host = match raw_host.split_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => h,
            Some(_) => "",
            None => raw_host,
        }
        .trim_end_matches('.')
        .to_ascii_lowercase();
        if req_host.is_empty() || req_host != expected_sni {
            return (
                StatusCode::MISDIRECTED_REQUEST,
                "Host header does not match TLS server name",
            )
                .into_response();
        }
    }
    // Through the front door is never "this computer", whatever the relay says.
    let front_door_ip = req
        .extensions()
        .get::<frontdoor::FrontDoorClient>()
        .map(|c| c.0.clone());
    let via_front_door = front_door_ip.is_some();
    if via_front_door {
        req.headers_mut()
            .insert("x-homestead-via-front-door", HeaderValue::from_static("1"));
    }
    let lan_https_peer = req
        .extensions()
        .get::<lan_https::LanHttpsClient>()
        .map(|c| c.0);
    let via_lan_https = lan_https_peer.is_some();
    let connect_ip = lan_https_peer.or_else(|| {
        req.extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|c| c.0)
    });
    let loopback = !via_front_door && connect_ip.is_some_and(|c| c.ip().is_loopback());
    if loopback {
        req.headers_mut()
            .insert("x-homestead-peer", HeaderValue::from_static("loopback"));
    }
    let ip_bucket = front_door_ip
        .as_deref()
        .and_then(client_ip_bucket)
        .or_else(|| connect_ip.and_then(|c| client_ip_bucket(&c.to_string())));
    if let Some(bucket) = ip_bucket {
        if let Ok(val) = HeaderValue::from_str(&bucket) {
            req.headers_mut().insert("x-homestead-client-ip", val);
        }
    }
    let mut res = next.run(req).await;
    if via_front_door || via_lan_https {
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

async fn list_types(State(hub): State<AppState>, Auth(_): Auth) -> ApiResult {
    ok_json(json!({ "results": hub.store.collections()? }))
}

async fn list_types_typescript(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    let collections = match &who {
        homestead_core::Principal::App { id, .. } => {
            pages::app_typescript_collections(&hub, id)?
        }
        _ => hub.store.collections()?,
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
    who.require_admin()?;
    let body = parse_json(&body)?;
    let spec: Collection = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("collection spec isn't valid: {e}"))))?;
    let created = hub.store.register_collection(&spec, &who.path())?;
    hub.store
        .log_auth(&who.path(), "type.create", &format!("types/{}", created.name))?;
    ok_json(created)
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
}

async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(collection): Path<String>,
    Query(q): Query<ListQuery>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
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
            search: q.search,
            search_mode: q.search_mode,
        },
        schema_ver,
    )?;
    let mut body = json!({
        "results": result.results.iter().map(Resource::to_json).collect::<Vec<_>>(),
    });
    if let Some(token) = result.next_page_token {
        body["next_page_token"] = token.into();
    }
    Ok(Json(body).into_response())
}

#[derive(Deserialize)]
struct CreateQuery {
    id: Option<String>,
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
        return auth::collection_method(&hub, &headers, coll, method, body);
    }
    let who = auth::require(&hub, &headers)?;
    let schema_ver = schema_version(&headers)?;
    let res = ops::create_with_version(&hub, &who, &collection, q.id.as_deref(), body, schema_ver)?;
    Ok(resource_response(&res))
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
    let schema_ver = schema_version(&headers)?;
    let patch = parse_json(&body)?;
    let res = ops::update_with_version(
        &hub,
        &who,
        &collection,
        &id,
        patch,
        if_match(&headers).as_deref(),
        schema_ver,
    )?;
    Ok(resource_response(&res))
}

async fn delete_one(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = schema_version(&headers)?;
    let res = ops::delete_with_version(
        &hub,
        &who,
        &collection,
        &id,
        if_match(&headers).as_deref(),
        schema_ver,
    )?;
    Ok(resource_response(&res))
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
            let schema_ver = schema_version(&headers)?;
            let res = ops::undelete_with_version(
                &hub,
                &who,
                &collection,
                id,
                if_match(&headers).as_deref(),
                schema_ver,
            )?;
            Ok(resource_response(&res))
        }
        ("people", m) => auth::person_method(&hub, &who, id, m, body),
        (_, other) => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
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

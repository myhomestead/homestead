//! OAuth endpoints, so agents connect by signing in rather than with
//! pasted tokens. See `homestead_core::oauth` for the rules.
//!
//! | What | Route |
//! | --- | --- |
//! | Protected resource metadata (RFC 9728) | `GET /.well-known/oauth-protected-resource[/mcp]` |
//! | Authorization server metadata (RFC 8414) | `GET /.well-known/oauth-authorization-server` |
//! | Register a client (RFC 7591) | `POST /oauth/register` |
//! | Start signing in | `GET /oauth/authorize` → the console's approval page |
//! | Tokens | `POST /oauth/token` (`authorization_code`, `refresh_token`) |
//! | Revoke (RFC 7009) | `POST /oauth/revoke` |
//! | The approval page's request | `GET /v1/oauth-requests/{id}`, `POST …:approve`, `POST …:deny` |
//! | Connected agents | `GET /v1/agent-connections`, `DELETE /v1/agent-connections/{id}` |
//!
//! Addresses follow how the hub was reached: `http://localhost:8787` on
//! this computer, the Homestead's own address otherwise, so an agent on
//! the same machine signs in without the front door.

use std::collections::HashMap;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use homestead_core::bindings::CollectionResolution;
use homestead_core::oauth::OAuthError;
use homestead_core::schema::Collection;
use homestead_core::{Error, Principal};
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

/// The hub's address as this request reached it.
pub fn base_url(hub: &Hub, headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let name = host.rsplit_once(':').map_or(
        host,
        |(h, p)| if p.parse::<u16>().is_ok() { h } else { host },
    );
    if matches!(name, "localhost" | "127.0.0.1" | "[::1]") && !host.is_empty() {
        format!("http://{host}")
    } else {
        hub.origin().trim_end_matches('/').to_string()
    }
}

pub fn resource_metadata_url(hub: &Hub, headers: &HeaderMap) -> String {
    format!(
        "{}/.well-known/oauth-protected-resource/mcp",
        base_url(hub, headers)
    )
}

/// The 401 an MCP client gets before signing in, pointing at the metadata.
pub fn challenge(hub: &Hub, headers: &HeaderMap, err: ApiError) -> Response {
    let mut res = err.into_response();
    let value = format!(
        "Bearer resource_metadata=\"{}\", scope=\"{}\"",
        resource_metadata_url(hub, headers),
        homestead_core::oauth::SCOPE
    );
    if let Ok(v) = HeaderValue::from_str(&value) {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    res
}

pub async fn protected_resource(State(hub): State<AppState>, headers: HeaderMap) -> Response {
    let base = base_url(&hub, &headers);
    let name = hub
        .store
        .setting("homestead_name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Homestead".into());
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "scopes_supported": [homestead_core::oauth::SCOPE],
        "bearer_methods_supported": ["header"],
        "resource_name": name,
    }))
    .into_response()
}

pub async fn server_metadata(State(hub): State<AppState>, headers: HeaderMap) -> Response {
    Json(homestead_core::oauth::server_metadata(&base_url(
        &hub, &headers,
    )))
    .into_response()
}

fn oauth_error(status: StatusCode, e: OAuthError) -> Response {
    let mut res = (
        status,
        Json(json!({"error": e.error, "error_description": e.description})),
    )
        .into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

pub async fn register(
    State(hub): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let ip = crate::auth::client_ip(&headers);
    if let Err(e) = hub.limiter_check(&format!("oauth-register:{ip}"), 10, Duration::from_secs(3600)) {
        return e.into_response();
    }
    if let Err(e) = hub.limiter_check("oauth-register-global", 200, Duration::from_secs(3600)) {
        return e.into_response();
    }
    let body: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(v) if v.is_object() => v,
        _ => {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                OAuthError {
                    error: "invalid_client_metadata",
                    description: "registration body must be a JSON object".into(),
                },
            )
        }
    };
    let name = body["client_name"].as_str().unwrap_or("");
    let uris: Vec<String> = body["redirect_uris"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let schema_version: u32 = match body.get("schema_version") {
        None | Some(Value::Null) => 1,
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(ver) => ver,
            None => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_client_metadata",
                        description: "schema_version must be a positive integer".into(),
                    },
                )
            }
        },
    };
    let collections: Vec<Collection> = match body.get("collections") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(colls) => colls,
            Err(e) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_client_metadata",
                        description: format!("invalid collections: {e}"),
                    },
                )
            }
        },
    };
    let scopes: Vec<String> = match (body.get("scopes"), body.get("scope")) {
        (Some(v), _) if !v.is_null() => match serde_json::from_value::<Vec<String>>(v.clone()) {
            Ok(s) => s,
            Err(e) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_scope",
                        description: format!("scopes must be an array of strings: {e}"),
                    },
                )
            }
        },
        (_, Some(v)) if !v.is_null() => match v.as_str() {
            Some(s) => s.split_whitespace().map(str::to_string).collect(),
            None => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_scope",
                        description: "scope must be a string".into(),
                    },
                )
            }
        },
        _ => Vec::new(),
    };
    let ai: Option<homestead_core::app::AiManifestConfig> = match body.get("ai") {
        None | Some(Value::Null) => None,
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(cfg) => Some(cfg),
            Err(e) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_client_metadata",
                        description: format!("invalid ai config: {e}"),
                    },
                )
            }
        },
    };
    let access: Option<homestead_core::access::AccessPolicy> = match body.get("access") {
        None | Some(Value::Null) => None,
        Some(v) => match serde_json::from_value(v.clone()) {
            Ok(pol) => Some(pol),
            Err(e) => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    OAuthError {
                        error: "invalid_client_metadata",
                        description: format!("invalid access policy: {e}"),
                    },
                )
            }
        },
    };
    let native_links: Option<homestead_core::app::NativeLinksConfig> =
        match body.get("native_links") {
            None | Some(Value::Null) => None,
            Some(v) => match serde_json::from_value(v.clone()) {
                Ok(nl) => Some(nl),
                Err(e) => {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        OAuthError {
                            error: "invalid_client_metadata",
                            description: format!("invalid native_links: {e}"),
                        },
                    )
                }
            },
        };
    match hub.store.register_client_with_options(
        name,
        &uris,
        schema_version,
        &collections,
        &scopes,
        ai.as_ref(),
        access.as_ref(),
        native_links.as_ref(),
    ) {
        Ok(c) => {
            let mut resp = json!({
                "client_id": c.client_id,
                "client_name": c.client_name,
                "redirect_uris": c.redirect_uris,
                "schema_version": c.schema_version,
                "collections": c.collections,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
                "client_id_issued_at": chrono::Utc::now().timestamp(),
            });
            if let Some(ai_cfg) = &c.ai {
                resp["ai"] = serde_json::to_value(ai_cfg).unwrap_or(Value::Null);
            }
            if let Some(acc) = &c.access {
                resp["access"] = serde_json::to_value(acc).unwrap_or(Value::Null);
            }
            if let Some(nl) = &c.native_links {
                resp["native_links"] = serde_json::to_value(nl).unwrap_or(Value::Null);
            }
            (StatusCode::CREATED, Json(resp)).into_response()
        }
        Err(e) => oauth_error(StatusCode::BAD_REQUEST, e),
    }
}

fn page(status: StatusCode, title: &str, text: &str) -> Response {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width'><title>{t}</title>\
         <body style='font:18px/1.5 system-ui;max-width:32rem;margin:3rem auto;padding:0 1rem'><h1>{t}</h1><p>{x}</p>",
        t = esc(title),
        x = esc(text)
    );
    let mut res = (status, html).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
    );
    res
}

/// `GET /oauth/authorize`: checks the request, then sends the person to the
/// console's approval page.
pub async fn authorize(
    State(hub): State<AppState>,
    headers: HeaderMap,
    axum::extract::RawQuery(raw_query): axum::extract::RawQuery,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ip = crate::auth::client_ip(&headers);
    if let Err(e) = hub.limiter_check(&format!("oauth-authorize:{ip}"), 30, Duration::from_secs(600))
    {
        return e.into_response();
    }
    if let Err(e) = hub.limiter_check("oauth-authorize-global", 300, Duration::from_secs(600)) {
        return e.into_response();
    }
    let get = |k: &str| q.get(k).map(String::as_str);
    let (Some(client_id), Some(redirect_uri)) = (get("client_id"), get("redirect_uri")) else {
        return page(
            StatusCode::BAD_REQUEST,
            "Can't connect",
            "The agent's sign-in link is missing parts. Try connecting again from the agent.",
        );
    };
    let via_front_door = headers.get("x-homestead-via-front-door").is_some();
    // A published app: read its description first (off the async threads).
    // Over the public front door, never let an unauthenticated internet visitor
    // trigger outbound HTTPS fetches or SQLite writes: require sign-in first.
    if client_id.starts_with("https://") || client_id.starts_with("http://") {
        if via_front_door {
            let signed_in = matches!(
                crate::auth::require_read(&hub, &headers),
                Ok(Principal::Person { .. })
            );
            if !signed_in {
                let next = match raw_query {
                    Some(q) if !q.is_empty() => format!("/oauth/authorize?{q}"),
                    _ => "/oauth/authorize".to_string(),
                };
                return crate::auth::sign_in_redirect(&hub, &next)
                    .map_or_else(IntoResponse::into_response, IntoResponse::into_response);
            }
        }
        let (h, id) = (hub.clone(), client_id.to_string());
        let fetched =
            tokio::task::spawn_blocking(move || crate::appclients::refresh_document(&h, &id)).await;
        match fetched {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return page(StatusCode::BAD_REQUEST, "Can't connect", &e.to_string()),
            Err(e) => {
                return page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Can't connect",
                    &e.to_string(),
                )
            }
        }
    }
    let client = match hub.store.check_redirect(client_id, redirect_uri) {
        Ok(c) => c,
        Err(e) => return page(StatusCode::BAD_REQUEST, "Can't connect", &e.to_string()),
    };
    let issuer = base_url(&hub, &headers);
    let back = |error: &str, description: &str| {
        let mut params = vec![
            ("error", error),
            ("error_description", description),
            ("iss", issuer.as_str()),
        ];
        if let Some(s) = get("state") {
            params.push(("state", s));
        }
        crate::auth::redirect(&homestead_core::oauth::redirect_with(redirect_uri, &params))
            .into_response()
    };
    if get("response_type") != Some("code") {
        return back(
            "unsupported_response_type",
            "only response_type=code is supported",
        );
    }
    if let Some(resource) = get("resource") {
        let resource = resource.trim_end_matches('/');
        if resource != format!("{issuer}/mcp")
            && resource != issuer
            && resource != hub.origin().trim_end_matches('/')
        {
            return back("invalid_target", "that resource isn't this Homestead");
        }
    }
    match hub.store.start_authorization(
        &client,
        redirect_uri,
        get("code_challenge").unwrap_or(""),
        get("code_challenge_method").unwrap_or(""),
        get("state"),
        get("scope"),
    ) {
        Ok(id) => crate::auth::redirect(&format!("{issuer}/#/authorize/{id}")).into_response(),
        Err(e) => back(e.error, &e.description),
    }
}

/// `POST /oauth/token`, form-encoded.
pub async fn token(
    State(hub): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let form: HashMap<String, String> = form_urlencoded(&body);
    let get = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
    let ip = crate::auth::client_ip(&headers);
    if let Err(e) = hub.limiter_check(
        &format!("oauth-token:{ip}:{}", get("client_id")),
        120,
        Duration::from_secs(60),
    ) {
        return e.into_response();
    }
    let result = match get("grant_type") {
        "authorization_code" => hub.store.exchange_code(
            get("code"),
            get("client_id"),
            get("redirect_uri"),
            get("code_verifier"),
        ),
        "refresh_token" => hub
            .store
            .refresh_agent(get("refresh_token"), get("client_id")),
        _ => Err(OAuthError {
            error: "unsupported_grant_type",
            description: "use authorization_code or refresh_token".into(),
        }),
    };
    match result {
        Ok(t) => {
            let mut res = Json(t).into_response();
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            res
        }
        Err(e) => oauth_error(StatusCode::BAD_REQUEST, e),
    }
}

/// `POST /oauth/revoke`, form-encoded. Always answers 200 (RFC 7009).
pub async fn revoke(State(hub): State<AppState>, body: axum::body::Bytes) -> Response {
    let form = form_urlencoded(&body);
    if let Some(t) = form.get("token") {
        let _ = hub.store.revoke_agent_token(t);
    }
    StatusCode::OK.into_response()
}

fn form_urlencoded(body: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(body);
    let decode = |s: &str| {
        let s = s.replace('+', " ");
        let bytes = s.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    out.push(b);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    text.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (decode(k), decode(v))
        })
        .collect()
}

fn signed_in_person(who: &Principal) -> Result<(String, homestead_core::Role), ApiError> {
    match who {
        Principal::Person { id, role } => Ok((format!("people/{id}"), *role)),
        _ => Err(ApiError(Error::PermissionDenied(
            "sign in as yourself to connect an agent".into(),
        ))),
    }
}

/// `GET /v1/oauth-requests/{id}`: what the approval page shows.
pub async fn get_request(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    signed_in_person(&who)?;
    ok_json(
        serde_json::to_value(hub.store.authorization_request(&id)?)
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
    )
}

/// `POST /v1/oauth-requests/{id}:approve` and `:deny`.
/// Accepts either legacy `{"read": [...], "read_seconds": 3600}` or tiered
/// persistent grants `{"read": [...], "write": [...], "propose": [...],
/// "blobs_read": true, "include_builder": true, "read_seconds": null}`.
pub async fn decide(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let (person, role) = signed_in_person(&who)?;
    let body: Value = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let issuer = base_url(&hub, &headers);
    let to = match id_method.split_once(':') {
        Some((id, "approve")) => {
            let str_list = |key: &str| -> Vec<String> {
                body[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            };
            let read = str_list("read");
            let write = str_list("write");
            let propose = str_list("propose");
            let blobs_read = body["blobs_read"].as_bool().unwrap_or(false);
            let include_builder = body["include_builder"].as_bool().unwrap_or(true);
            let read_seconds = match body.get("read_seconds") {
                Some(Value::Number(n)) => n.as_i64(),
                Some(Value::Null) | None => None,
                _ => None,
            };
            let resolutions: HashMap<String, CollectionResolution> =
                match body.get("collection_resolutions") {
                    None | Some(Value::Null) => HashMap::new(),
                    Some(v) => serde_json::from_value(v.clone()).map_err(|e| {
                        ApiError(Error::invalid(format!("invalid collection_resolutions: {e}")))
                    })?,
                };
            let grants = homestead_core::oauth::AgentGrantSpec {
                read,
                write,
                propose,
                blobs_read,
                include_builder,
                read_seconds,
            };
            hub.store.approve_authorization_with_grants(
                id,
                &person,
                role,
                &grants,
                &issuer,
                &resolutions,
            )?
        }
        Some((id, "deny")) => hub.store.deny_authorization(id, &issuer)?,
        _ => return Err(ApiError(Error::NotFound("use :approve or :deny".into()))),
    };
    ok_json(json!({"redirect_uri": to}))
}

/// `GET /v1/agent-connections`: admins see everyone's, others their own.
pub async fn list_connections(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    let (person, role) = signed_in_person(&who)?;
    let filter = (role != homestead_core::Role::Admin).then_some(person.as_str());
    ok_json(json!({"results": hub.store.agent_connections(filter)?}))
}

/// `PATCH /v1/agent-connections/{id}`: update an AI assistant's persistent
/// per-collection permissions without reconnecting OAuth.
pub async fn patch_connection(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let (person, role) = signed_in_person(&who)?;
    let owner = hub.store.agent_connection_owner(&id)?;
    if owner != person && role != homestead_core::Role::Admin {
        return Err(ApiError(Error::PermissionDenied(
            "only the person who connected it, or an admin, can update its permissions".into(),
        )));
    }
    let grants: homestead_core::oauth::AgentGrantSpec = serde_json::from_slice(&body)
        .map_err(|e| ApiError(Error::invalid(format!("invalid permissions payload: {e}"))))?;
    let updated = hub
        .store
        .update_agent_connection_grants(&id, &person, role, &grants)?;
    ok_json(
        serde_json::to_value(updated)
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
    )
}

/// `DELETE /v1/agent-connections/{id}`: disconnect an agent.
pub async fn delete_connection(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let (person, role) = signed_in_person(&who)?;
    let owner = hub.store.agent_connection_owner(&id)?;
    if owner != person && role != homestead_core::Role::Admin {
        return Err(ApiError(Error::PermissionDenied(
            "only the person who connected it, or an admin, can disconnect it".into(),
        )));
    }
    hub.store.revoke_connection(&id)?;
    hub.store.log_auth(
        &person,
        "agent.disconnect",
        &format!("agent-connections/{id}"),
    )?;
    ok_json(json!({}))
}

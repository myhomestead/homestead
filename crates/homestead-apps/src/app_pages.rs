//! App-origin page serving and live OXC TypeScript/JSX compilation for Homestead.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use homebase_server::pages::{
    app_from_host, app_typescript_collections, icon_svg_response, pwa_manifest_response,
    sdk_response, sdk_typescript, serve_console, ui_css_with_accent, APP_SW_JS,
    CONSOLE_APPLE_TOUCH_ICON, SDK_JS,
};
use homebase_server::{ApiError, AppState, Hub};
use homestead_core::Error;

pub const RUNTIME_REACT_JS: &str = include_str!("../runtime/react.js");
pub const RUNTIME_UI_JS: &str = include_str!("../runtime/ui.js");
pub const RUNTIME_ICONS_JS: &str = include_str!("../runtime/icons.js");
pub const RUNTIME_UI_CSS: &str = include_str!("../runtime/ui-runtime.css");

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "ts" | "tsx" | "jsx" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serves `path` from an app's installed version.
pub fn serve(hub: &Hub, app_id: &str, path: &str) -> Result<Response, ApiError> {
    match path {
        "/sw.js" | "/_homestead/sw.js" => {
            let mut res = sdk_response(APP_SW_JS, "text/javascript; charset=utf-8");
            res.headers_mut().insert(
                header::HeaderName::from_static("service-worker-allowed"),
                HeaderValue::from_static("/"),
            );
            return Ok(res);
        }
        "/_homestead/sdk.js" => return Ok(sdk_response(SDK_JS, "text/javascript; charset=utf-8")),
        "/_homestead/react.js" => {
            return Ok(sdk_response(
                RUNTIME_REACT_JS,
                "text/javascript; charset=utf-8",
            ));
        }
        "/_homestead/ui.js" => {
            return Ok(sdk_response(RUNTIME_UI_JS, "text/javascript; charset=utf-8"));
        }
        "/_homestead/icons.js" => {
            return Ok(sdk_response(
                RUNTIME_ICONS_JS,
                "text/javascript; charset=utf-8",
            ));
        }
        "/_homestead/ui-runtime.css" => {
            return Ok(sdk_response(RUNTIME_UI_CSS, "text/css; charset=utf-8"));
        }
        "/_homestead/sdk.d.ts" | "/_homestead/homestead.d.ts" => {
            let collections = app_typescript_collections(hub, app_id)?;
            return Ok(sdk_response(
                sdk_typescript(&collections),
                "text/plain; charset=utf-8",
            ));
        }
        "/_homestead/ui.css" => {
            let accent = hub
                .store
                .homestead_accent_color()
                .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
            return Ok(sdk_response(
                ui_css_with_accent(accent),
                "text/css; charset=utf-8",
            ));
        }
        _ => {}
    }
    let manifest = hub
        .store
        .manifest(app_id)?
        .ok_or_else(|| ApiError(Error::NotFound(format!("no app named {app_id}"))))?;
    let path = path.trim_start_matches('/');
    let path = if path.is_empty() {
        manifest
            .pages
            .as_ref()
            .map(|p| p.entry.clone())
            .ok_or_else(|| ApiError(Error::NotFound(format!("{app_id} has no pages"))))?
    } else {
        path.to_string()
    };
    // Handler code stays on the hub.
    if manifest.handlers.iter().any(|h| h.file == path) || path == "manifest.json" {
        return Err(ApiError(Error::NotFound(format!("{path} isn't a page"))));
    }
    let bytes = match hub.store.app_file(app_id, &path) {
        Ok(b) => b,
        Err(_) if path == "manifest.webmanifest" => {
            let accent = hub
                .store
                .homestead_accent_color()
                .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
            return Ok(pwa_manifest_response(
                &manifest.display_name,
                &manifest.description,
                accent,
            ));
        }
        Err(_) if path == "icon.svg" => {
            let accent = hub
                .store
                .homestead_accent_color()
                .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
            return Ok(icon_svg_response(&manifest.display_name, accent));
        }
        Err(_) if path == "apple-touch-icon.png" => {
            let mut res = (StatusCode::OK, CONSOLE_APPLE_TOUCH_ICON).into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
            return Ok(res);
        }
        Err(e) => return Err(e.into()),
    };
    let version = hub
        .store
        .app_versions(app_id)?
        .into_iter()
        .find(|v| v.current);
    let body_bytes = if crate::bundler::needs_compile(&path) {
        let available = hub.store.app_file_paths(app_id)?;
        let cache_key = crate::bundler::live_cache_key(&bytes, &available);
        let source = String::from_utf8(bytes)
            .map_err(|_| ApiError(Error::invalid(format!("{path} is not valid UTF-8"))))?;
        let compiled = crate::bundler::compile_cached(&cache_key, &path, &source, &available)
            .map_err(|e| ApiError(Error::invalid(e)))?;
        compiled.as_bytes().to_vec()
    } else {
        bytes
    };
    let mut res = (StatusCode::OK, Body::from(body_bytes)).into_response();
    let h = res.headers_mut();
    let mut set = |name, value: &str| {
        if let Ok(v) = HeaderValue::from_str(value) {
            h.insert(name, v);
        }
    };
    set(header::CONTENT_TYPE, content_type(&path));
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; \
         frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    );
    set(header::REFERRER_POLICY, "no-referrer");
    set(header::CACHE_CONTROL, "no-cache");
    if let Some(v) = version {
        set(
            header::HeaderName::from_static("x-homestead-bundle-digest"),
            &v.digest,
        );
        set(
            header::HeaderName::from_static("x-homestead-bundle-signature"),
            &v.signature,
        );
    }
    Ok(res)
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(percent_decode_simple(v));
            }
        }
    }
    None
}

fn percent_decode_simple(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn safe_app_next(raw: Option<String>) -> String {
    match raw {
        Some(p)
            if p.starts_with('/')
                && !p.starts_with("//")
                && !p.starts_with("/\\")
                && !p.contains('\r')
                && !p.contains('\n') =>
        {
            p
        }
        _ => "/".to_string(),
    }
}

fn is_browser_html_nav(headers: &axum::http::HeaderMap, path: &str) -> bool {
    if headers.contains_key(header::AUTHORIZATION) {
        return false;
    }
    let accepts_html = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/html"));
    if !accepts_html {
        return false;
    }
    let last = path.rsplit('/').next().unwrap_or("");
    path == "/" || last.ends_with(".html") || last.ends_with(".htm") || !last.contains('.')
}

fn handle_app_enter(hub: &Hub, app_id: &str, req: &Request) -> Response {
    let query = req.uri().query().unwrap_or("");
    let next = safe_app_next(query_param(query, "next"));
    let ticket = query_param(query, "ticket").unwrap_or_default();
    let Some((gate_val, ttl_secs)) = hub.front_door_policy.consume_app_ticket(app_id, &ticket)
    else {
        if is_browser_html_nav(req.headers(), &next) {
            let loc = format!(
                "{}/v1/apps/{app_id}:authorizePage?return_to={}",
                hub.origin(),
                homebase_server::auth::percent_encode(&next)
            );
            return homebase_server::auth::redirect(&loc)
                .map_or_else(IntoResponse::into_response, IntoResponse::into_response);
        }
        return ApiError(Error::Unauthenticated(
            "invalid or expired app entry ticket".into(),
        ))
        .into_response();
    };
    let mut res = (StatusCode::FOUND, Body::empty()).into_response();
    let h = res.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&next) {
        h.insert(header::LOCATION, v);
    }
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let cookie = format!(
        "{}={gate_val}; Path=/; HttpOnly; SameSite=Lax; Max-Age={ttl_secs}; Secure",
        homebase_server::frontdoor_policy::APP_GATE_COOKIE
    );
    if let Ok(v) = HeaderValue::from_str(&cookie) {
        h.insert(header::SET_COOKIE, v);
    }
    res
}

fn app_origin_authorized(hub: &Hub, app_id: &str, headers: &axum::http::HeaderMap) -> bool {
    if let Some(c) = homebase_server::frontdoor_policy::app_gate_cookie(headers) {
        if hub.front_door_policy.check_app_gate(app_id, c) {
            return true;
        }
    }
    if let Some(tok) = homebase_server::auth::raw_token(headers) {
        if let Ok(who) = hub.store.authenticate(tok) {
            return match who {
                homestead_core::Principal::Superuser { .. }
                | homestead_core::Principal::User { .. } => true,
                homestead_core::Principal::Person { role, .. } => {
                    role != homestead_core::Role::Guest
                }
                homestead_core::Principal::App { id, .. } => id == app_id,
                homestead_core::Principal::Share { share, .. } => hub
                    .store
                    .share(&share)
                    .is_ok_and(|s| s.app == format!("apps/{app_id}")),
            };
        }
    }
    false
}

/// Host fallback for Homestead: serves preview sandboxes, `<app>.apps.<host>` origins,
/// and falls back to the Homebase/Homestead Console UI.
pub async fn fallback(State(hub): State<AppState>, req: Request) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("")
        .to_string();
    let via_front_door = req.headers().get("x-homestead-via-front-door").is_some();
    if matches!(
        homebase_server::hosts::classify(&host),
        homebase_server::hosts::Host::Preview { .. }
    ) {
        return match crate::sandboxes::preview(&hub, &host, req).await {
            Some(res) => res,
            None => ApiError(Error::NotFound("no such sandbox".into())).into_response(),
        };
    }
    if let Some(app) = app_from_host(&host) {
        let path = req.uri().path();
        if path == "/_homestead/enter" {
            return handle_app_enter(&hub, app, &req);
        }
        if via_front_door {
            if path == "/_homestead/sdk.d.ts" || path == "/_homestead/homestead.d.ts" {
                return ApiError(Error::NotFound("not found".into())).into_response();
            }
            if !app_origin_authorized(&hub, app, req.headers()) {
                if is_browser_html_nav(req.headers(), path) {
                    let back = match req.uri().query() {
                        Some(q) if !q.is_empty() => format!("{path}?{q}"),
                        _ => path.to_string(),
                    };
                    let loc = format!(
                        "{}/v1/apps/{app}:authorizePage?return_to={}",
                        hub.origin(),
                        homebase_server::auth::percent_encode(&back)
                    );
                    return homebase_server::auth::redirect(&loc)
                        .map_or_else(IntoResponse::into_response, IntoResponse::into_response);
                }
                return ApiError(Error::Unauthenticated("sign in first".into())).into_response();
            }
        }
        return serve(&hub, app, path).unwrap_or_else(IntoResponse::into_response);
    }
    serve_console(&hub, req.uri().path()).unwrap_or_else(|| {
        ApiError(Error::NotFound(format!("nothing at {}", req.uri().path()))).into_response()
    })
}

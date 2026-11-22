//! Serving app pages.
//!
//! Each app gets its own browser origin, `<app>.apps.<hub host>`, such as
//! `chores.apps.localhost:8787`. Browsers keep origins apart, so one app's
//! page can't read another's storage or ride on the hub's own sign-in
//! cookies. (`*.localhost` resolves to this computer in current browsers.)
//!
//! Pages load data through the API with a page token, which acts as the app
//! for the signed-in person and never with more than the app was granted.
//!
//! Every file is served with the bundle's digest and the hub's signature,
//! so a browser-side check can refuse code that was swapped in transit.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use homestead_core::Error;

use crate::{ApiError, AppState};

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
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

/// The app an app-origin host names: `chores.apps.localhost:8787` → `chores`.
pub fn app_from_host(host: &str) -> Option<&str> {
    match crate::hosts::classify(host) {
        crate::hosts::Host::App(app) => Some(app),
        _ => None,
    }
}

/// The page SDK, served on every app origin at `/_homestead/sdk.js`.
pub const SDK_JS: &str = include_str!("../../../sdk/js/homestead.js");
pub const SDK_TYPES: &str = include_str!("../../../sdk/js/homestead.d.ts");

fn sdk_response(body: &'static str, content_type: &'static str) -> Response {
    let mut res = (StatusCode::OK, body).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// Serves `path` from an app's installed version.
pub fn serve(hub: &crate::Hub, app_id: &str, path: &str) -> Result<Response, ApiError> {
    match path {
        "/_homestead/sdk.js" => return Ok(sdk_response(SDK_JS, "text/javascript; charset=utf-8")),
        "/_homestead/sdk.d.ts" => return Ok(sdk_response(SDK_TYPES, "text/plain; charset=utf-8")),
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
    let bytes = hub.store.app_file(app_id, &path)?;
    let version = hub
        .store
        .app_versions(app_id)?
        .into_iter()
        .find(|v| v.current);
    let mut res = (StatusCode::OK, Body::from(bytes)).into_response();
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

/// Requests to an app origin are app pages; anything else isn't found.
pub async fn fallback(State(hub): State<AppState>, req: Request) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let host = host.to_string();
    if matches!(
        crate::hosts::classify(&host),
        crate::hosts::Host::Preview { .. }
    ) {
        return match crate::sandboxes::preview(&hub, &host, req).await {
            Some(res) => res,
            None => ApiError(Error::NotFound("no such sandbox".into())).into_response(),
        };
    }
    match app_from_host(&host) {
        Some(app) => serve(&hub, app, req.uri().path()).unwrap_or_else(IntoResponse::into_response),
        None => console(req.uri().path()).unwrap_or_else(|| {
            ApiError(Error::NotFound(format!("nothing at {}", req.uri().path()))).into_response()
        }),
    }
}

const CONSOLE_HTML: &str = include_str!("../console/index.html");
const CONSOLE_JS: &str = include_str!("../console/app.js");
const CONSOLE_CSS: &str = include_str!("../console/style.css");

/// The console: the hub's own pages for running your Homestead, at `/`.
fn console(path: &str) -> Option<Response> {
    let (body, kind) = match path {
        "/" | "/index.html" => (CONSOLE_HTML, "text/html; charset=utf-8"),
        "/console/app.js" => (CONSOLE_JS, "text/javascript; charset=utf-8"),
        "/console/style.css" => (CONSOLE_CSS, "text/css; charset=utf-8"),
        _ => return None,
    };
    let mut res = body.into_response();
    let h = res.headers_mut();
    let set = |h: &mut axum::http::HeaderMap, k: header::HeaderName, v: &'static str| {
        h.insert(k, axum::http::HeaderValue::from_static(v));
    };
    set(h, header::CONTENT_TYPE, kind);
    set(h, header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(
        h,
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; img-src 'self' data: blob:; style-src 'self'; script-src 'self'; \
         connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    );
    set(h, header::REFERRER_POLICY, "no-referrer");
    set(h, header::CACHE_CONTROL, "no-cache");
    Some(res)
}

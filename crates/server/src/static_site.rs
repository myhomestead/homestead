//! Hardened static file and SPA hosting for `--public-dir` and installed Blueprint UIs.
//!
//! Routing rules:
//! - `/__homestead.json` serves runtime discovery metadata (`url`, `console_url`, `blueprint`)
//!   so static frontends never need to hardcode `http://localhost:8787` at build time.
//! - Subdomain-isolated Blueprint apps (`{blueprint}.apps.localhost:8787` or `{blueprint}--domain` via
//!   [`crate::hosts`]) run on their own browser origin and never receive the Hub's
//!   `__Host-hs_admin` superuser cookie.
//! - Path-mounted Blueprint fallbacks (`/apps/{blueprint}/...`) run with an opaque-origin CSP
//!   (`sandbox allow-scripts allow-forms allow-popups allow-downloads`) so they also
//!   cannot access Hub cookies.
//! - Root `--public-dir` serves the operator's own single-app frontend at `/` while the
//!   embedded Admin Console remains mounted at `/_/`. Superuser Console sessions use
//!   `hs_admin` / `__Host-hs_admin` (paired with `X-Homestead-Console: 1`), isolated from
//!   the end-user `hs_session` / `__Host-hs_session` cookie used by apps at `/`.

use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// Configuration for a mounted static site directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticSiteConfig {
    /// Filesystem directory containing the static assets (must contain `index.html` for SPA mode).
    pub dir: PathBuf,
    /// When `true`, unmatched `GET` paths without a file extension serve `index.html`.
    pub spa_fallback: bool,
    /// Optional Blueprint ID advertised via `/__homestead.json`.
    pub blueprint_id: Option<String>,
}

impl StaticSiteConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            spa_fallback: true,
            blueprint_id: None,
        }
    }

    pub fn with_spa_fallback(mut self, spa_fallback: bool) -> Self {
        self.spa_fallback = spa_fallback;
        self
    }

    pub fn with_blueprint_id(mut self, blueprint_id: impl Into<String>) -> Self {
        self.blueprint_id = Some(blueprint_id.into());
        self
    }
}

/// Runtime JSON config served at `/__homestead.json` for static frontends.
pub fn runtime_config_response(hub: &crate::Hub, blueprint_id: Option<&str>) -> Response {
    let origin = hub.origin();
    let console_url = format!("{}/_/", origin.trim_end_matches('/'));
    let body = json!({
        "url": origin,
        "api_url": format!("{}/v1", origin.trim_end_matches('/')),
        "mcp_url": format!("{}/mcp", origin.trim_end_matches('/')),
        "console_url": console_url,
        "blueprint": blueprint_id,
    });
    let mut res = (StatusCode::OK, axum::Json(body)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// Serves a static file (or SPA fallback) from `site` for `req_path`.
///
/// Returns `None` if the request path is unsafe, missing (without SPA fallback), or
/// the configured root directory does not exist.
pub fn serve_static_dir(
    hub: &crate::Hub,
    site: &StaticSiteConfig,
    req_path: &str,
    req_headers: &HeaderMap,
    sandboxed: bool,
) -> Option<Response> {
    if req_path == "/__homestead.json" {
        let mut res = runtime_config_response(hub, site.blueprint_id.as_deref());
        if sandboxed {
            res.headers_mut().insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            );
        }
        return Some(res);
    }

    let canon_root = std::fs::canonicalize(&site.dir).ok()?;
    if !canon_root.is_dir() {
        return None;
    }

    let rel = sanitize_rel_path(req_path)?;
    let mut candidate = if rel.as_os_str().is_empty() {
        canon_root.join("index.html")
    } else {
        canon_root.join(&rel)
    };

    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }

    let mut is_spa_fallback = false;
    let resolved = match resolve_inside_root(&canon_root, &candidate) {
        Some(path) => path,
        None => {
            if site.spa_fallback && should_spa_fallback(req_path) {
                is_spa_fallback = true;
                resolve_inside_root(&canon_root, &canon_root.join("index.html"))?
            } else {
                return None;
            }
        }
    };

    // Check optional precompressed sidecars (.br, .gz) for non-fallback or fallback files.
    let accept_encoding = req_headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (serve_path, content_encoding) =
        pick_precompressed(&canon_root, &resolved, accept_encoding);

    let meta = std::fs::metadata(&serve_path).ok()?;
    if !meta.is_file() {
        return None;
    }

    let etag = compute_etag(&meta, content_encoding);
    if let Some(inm) = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    {
        if etag_matches(inm, &etag) {
            let mut res = StatusCode::NOT_MODIFIED.into_response();
            if let Ok(v) = HeaderValue::from_str(&etag) {
                res.headers_mut().insert(header::ETAG, v);
            }
            apply_common_headers(
                res.headers_mut(),
                &resolved,
                is_spa_fallback,
                content_encoding,
                sandboxed,
            );
            return Some(res);
        }
    }

    let bytes = std::fs::read(&serve_path).ok()?;
    let mut res = (StatusCode::OK, bytes).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(mime_for_path(&resolved)),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    apply_common_headers(h, &resolved, is_spa_fallback, content_encoding, sandboxed);
    Some(res)
}

fn apply_common_headers(
    h: &mut HeaderMap,
    logical_path: &Path,
    is_spa_fallback: bool,
    content_encoding: Option<&'static str>,
    sandboxed: bool,
) {
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("strict-origin-when-cross-origin"),
    );

    if let Some(enc) = content_encoding {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }

    let is_html = is_spa_fallback
        || logical_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"));

    let cache_control = if is_html {
        "no-cache"
    } else if logical_path
        .components()
        .any(|c| matches!(c, Component::Normal(s) if s == "assets"))
    {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=3600"
    };
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache_control));

    if sandboxed {
        h.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "sandbox allow-scripts allow-forms allow-popups allow-downloads",
            ),
        );
    }
}

/// Sanitizes a URL path into a safe relative filesystem path.
/// Rejects null bytes, backslashes, `..`, `.` segments, and hidden dotfiles (`.env`, `.git`, etc.).
fn sanitize_rel_path(raw: &str) -> Option<PathBuf> {
    if raw.contains('\0') || raw.contains('\\') {
        return None;
    }
    let decoded = percent_decode_path(raw)?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }
    let trimmed = decoded.trim_start_matches('/');
    if trimmed.is_empty() {
        return Some(PathBuf::new());
    }
    let mut out = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg == "." || seg == ".." || seg.starts_with('.') {
            return None;
        }
        out.push(seg);
    }
    Some(out)
}

fn percent_decode_path(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn resolve_inside_root(canon_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let canon = std::fs::canonicalize(candidate).ok()?;
    if !canon.starts_with(canon_root) || !canon.is_file() {
        return None;
    }
    Some(canon)
}

fn should_spa_fallback(req_path: &str) -> bool {
    let trimmed = req_path.trim_end_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let last = trimmed.rsplit('/').next().unwrap_or("");
    // Paths with a file extension (e.g. /missing.js, /logo.png) should return 404, not index.html.
    !last.contains('.')
}

fn pick_precompressed(
    canon_root: &Path,
    resolved: &Path,
    accept_encoding: &str,
) -> (PathBuf, Option<&'static str>) {
    let has_enc = |target: &str| {
        accept_encoding
            .split(',')
            .any(|part| part.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(target))
    };
    if has_enc("br") {
        let mut br = resolved.as_os_str().to_os_string();
        br.push(".br");
        if let Some(p) = resolve_inside_root(canon_root, Path::new(&br)) {
            return (p, Some("br"));
        }
    }
    if has_enc("gzip") {
        let mut gz = resolved.as_os_str().to_os_string();
        gz.push(".gz");
        if let Some(p) = resolve_inside_root(canon_root, Path::new(&gz)) {
            return (p, Some("gzip"));
        }
    }
    (resolved.to_path_buf(), None)
}

fn compute_etag(meta: &std::fs::Metadata, encoding: Option<&str>) -> String {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let enc = encoding.unwrap_or("raw");
    format!("W/\"{}-{}-{enc}\"", meta.len(), mtime)
}

fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    fn norm(s: &str) -> &str {
        let t = s.trim();
        t.strip_prefix("W/").unwrap_or(t)
    }
    let target = norm(etag);
    if_none_match.split(',').any(|cand| {
        let c = cand.trim();
        c == "*" || norm(c) == target
    })
}

fn mime_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("svg") => "image/svg+xml; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("pdf") => "application/pdf",
        Some("map") => "application/json; charset=utf-8",
        _ => "application/octet-stream",
    }
}

//! Embedded Console UI static assets and generated TypeScript SDK types (`GET /v1/types:typescript`).

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use homestead_core::Error;

use crate::{ApiError, AppState};

pub const SDK_TYPES: &str = include_str!("../console/homestead.d.ts");

const CONSOLE_HTML: &str = include_str!("../console/index.html");
const CONSOLE_JS: &str = include_str!("../console/app.js");
const CONSOLE_CSS: &str = include_str!("../console/style.css");
const CONSOLE_SW: &str = include_str!("../console/sw.js");
const CONSOLE_APPLE_TOUCH_ICON: &[u8] = include_bytes!("../console/apple-touch-icon.png");
const CONSOLE_ART_HOME_HEARTH: &[u8] = include_bytes!("../console/art/home-hearth.jpg");
const CONSOLE_ART_STUDIO_ATELIER: &[u8] = include_bytes!("../console/art/studio-atelier.jpg");
const CONSOLE_ART_WELCOME_DOORWAY: &[u8] = include_bytes!("../console/art/welcome-doorway.jpg");

const RESERVED_TS_INTERFACES: &[&str] = &[
    "Resource",
    "Money",
    "HomesteadInfo",
    "FieldSchema",
    "CollectionSchema",
    "ListOptions",
    "ListAllOptions",
    "ListResult",
    "ChangeEvent",
    "WatchOptions",
    "Blob",
    "Link",
    "LinkListOptions",
    "NotifyOptions",
    "Notification",
    "Records",
    "HomesteadError",
    "PageClient",
    "CollectionRecordMap",
    "AiCapabilities",
    "AiUsage",
    "AiGenerateRequest",
    "AiGenerateResponse",
    "AiClassifyRequest",
    "AiClassifyResponse",
    "AiExtractRequest",
    "AiExtractResponse",
    "PageAiClient",
    "OfflineMutation",
    "OfflineConflict",
    "OfflineStatus",
    "OfflineSyncResult",
    "OfflineController",
    "ResourcePath",
    "BlobPath",
    "SearchHit",
    "SearchOptions",
    "CelExpr",
    "CelField",
    "CelBuilder",
    "CollectionClient",
    "CollectionPathMap",
    "OAuthOptions",
    "OAuthController",
    "CreateClientOptions",
    "HomesteadClient",
];

fn to_pascal_case(raw: &str) -> String {
    let mut out = String::new();
    for part in raw.split(|c: char| !c.is_ascii_alphanumeric()) {
        if part.is_empty() {
            continue;
        }
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() || !out.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
        format!("Collection{out}")
    } else {
        out
    }
}

fn sanitize_jsdoc(s: &str) -> String {
    s.replace("*/", "* /").replace(['\r', '\n'], " ")
}

fn ts_kind(
    kind: &homestead_core::Kind,
    path_types: &std::collections::HashMap<String, String>,
) -> String {
    use homestead_core::Kind;
    match kind {
        Kind::String { .. } | Kind::Timestamp => "string".to_string(),
        Kind::Reference { collection } => path_types.get(collection).cloned().unwrap_or_else(|| {
            format!(
                "ResourcePath<{}>",
                serde_json::to_string(collection).unwrap_or_else(|_| "\"\"".into())
            )
        }),
        Kind::Enum { values } => {
            if values.is_empty() {
                "string".to_string()
            } else {
                values
                    .iter()
                    .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "\"\"".to_string()))
                    .collect::<Vec<_>>()
                    .join(" | ")
            }
        }
        Kind::Number { .. } | Kind::Integer { .. } => "number".to_string(),
        Kind::Bool => "boolean".to_string(),
        Kind::Money => "Money".to_string(),
        Kind::Array { of, .. } => {
            let inner = ts_kind(of, path_types);
            if matches!(of.as_ref(), Kind::Enum { values } if values.len() > 1) {
                format!("({inner})[]")
            } else {
                format!("{inner}[]")
            }
        }
        Kind::Object { fields } => {
            if fields.is_empty() {
                "Record<string, unknown>".to_string()
            } else {
                let parts: Vec<String> = fields
                    .iter()
                    .map(|f| {
                        let opt = if f.required { "" } else { "?" };
                        format!("{}{}: {}", f.name, opt, ts_kind(&f.kind, path_types))
                    })
                    .collect();
                format!("{{ {}; }}", parts.join("; "))
            }
        }
    }
}

fn is_plain_ts_key(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn format_ts_key(s: &str) -> String {
    if is_plain_ts_key(s) {
        s.to_string()
    } else {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
    }
}

/// Renders TypeScript interfaces and branded AEP-122 path types for the given collections.
pub fn typescript_for_collections(collections: &[homestead_core::Collection]) -> String {
    use std::collections::{HashMap, HashSet};
    use std::fmt::Write;

    // Order parents before children so nested template-literal path aliases can reference parent aliases.
    let mut ordered: Vec<&homestead_core::Collection> = collections.iter().collect();
    ordered.sort_by(|a, b| a.depth().cmp(&b.depth()).then_with(|| a.name.cmp(&b.name)));

    let mut out = String::new();
    out.push_str("// ---- Generated collection types -------------------------------------------\n");
    let mut seen_ifaces: HashSet<String> = HashSet::new();
    let mut resolved: Vec<(&homestead_core::Collection, String, String)> = Vec::new();
    let mut path_types: HashMap<String, String> = HashMap::new();
    path_types.insert("blobs".to_string(), "BlobPath".to_string());

    for coll in &ordered {
        let base_name = if !coll.type_name.is_empty() {
            coll.type_name.as_str()
        } else {
            coll.segment()
        };
        let mut iface = to_pascal_case(base_name);
        if (RESERVED_TS_INTERFACES.contains(&iface.as_str()) || seen_ifaces.contains(&iface))
            && coll.parent.is_some()
        {
            let qualified = to_pascal_case(&coll.name);
            if !RESERVED_TS_INTERFACES.contains(&qualified.as_str())
                && !seen_ifaces.contains(&qualified)
            {
                iface = qualified;
            }
        }
        if RESERVED_TS_INTERFACES.contains(&iface.as_str()) || seen_ifaces.contains(&iface) {
            iface.push_str("Record");
        }
        while seen_ifaces.contains(&iface) {
            iface.push('_');
        }
        seen_ifaces.insert(iface.clone());
        let path_alias = format!("{iface}Path");
        path_types.insert(coll.name.clone(), path_alias.clone());
        resolved.push((coll, iface, path_alias));
    }

    let parent_path_expr = |parent_key: &str, map: &HashMap<String, String>| -> String {
        if let Some(alias) = map.get(parent_key) {
            return alias.clone();
        }
        let segs: Vec<&str> = parent_key.split('/').collect();
        let mut expr = format!(
            "ResourcePath<{}>",
            serde_json::to_string(segs[0]).unwrap_or_else(|_| "\"\"".into())
        );
        for seg in segs.iter().skip(1) {
            expr = format!("`${{{expr}}}/{seg}/${{string}}`");
        }
        expr
    };

    if !resolved.is_empty() {
        out.push('\n');
        for (coll, _, path_alias) in &resolved {
            if let Some(parent_key) = coll.parent.as_deref() {
                let p_expr = parent_path_expr(parent_key, &path_types);
                let seg = coll.segment();
                let _ = writeln!(
                    out,
                    "export type {path_alias} = `${{{p_expr}}}/{seg}/${{string}}`;"
                );
            } else {
                let _ = writeln!(
                    out,
                    "export type {path_alias} = ResourcePath<{}>;",
                    serde_json::to_string(&coll.name).unwrap_or_else(|_| "\"\"".into())
                );
            }
        }
    }

    for (coll, iface, path_alias) in &resolved {
        out.push('\n');
        if !coll.description.trim().is_empty() {
            let _ = writeln!(out, "/** {} */", sanitize_jsdoc(coll.description.trim()));
        }
        let _ = writeln!(out, "export interface {iface} extends Resource {{");
        let _ = writeln!(out, "  path: {path_alias};");
        if let Some(parent_key) = coll.parent.as_deref() {
            let p_expr = parent_path_expr(parent_key, &path_types);
            let _ = writeln!(out, "  parent: {p_expr};");
        }
        for f in &coll.fields {
            if !f.description.trim().is_empty() {
                let _ = writeln!(out, "  /** {} */", sanitize_jsdoc(f.description.trim()));
            }
            let opt = if f.required { "" } else { "?" };
            let _ = writeln!(out, "  {}{}: {};", f.name, opt, ts_kind(&f.kind, &path_types));
        }
        out.push_str("}\n");
    }

    if !resolved.is_empty() {
        out.push_str("\nexport interface CollectionRecordMap {\n");
        for (coll, iface, _) in &resolved {
            let _ = writeln!(out, "  {}: {iface};", format_ts_key(&coll.name));
        }
        out.push_str("}\n");

        out.push_str("\nexport interface CollectionPathMap {\n");
        for (coll, _, path_alias) in &resolved {
            let _ = writeln!(out, "  {}: {path_alias};", format_ts_key(&coll.name));
        }
        out.push_str("}\n");
    }

    out
}

/// Returns the complete `.d.ts` file (static SDK types + generated collection interfaces).
pub fn sdk_typescript(collections: &[homestead_core::Collection]) -> String {
    format!(
        "{}\n\n{}",
        SDK_TYPES.trim_end(),
        typescript_for_collections(collections)
    )
}

fn pwa_manifest_response(name: &str, description: &str, accent_color: &str) -> Response {
    let safe_accent = homestead_core::validate_accent_color(accent_color)
        .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
    let short = if name.chars().count() > 14 {
        name.split_whitespace()
            .next()
            .unwrap_or(name)
            .chars()
            .take(14)
            .collect::<String>()
    } else {
        name.to_string()
    };
    let mut manifest = serde_json::json!({
        "name": name,
        "short_name": short,
        "start_url": "/",
        "display": "standalone",
        "background_color": "#F6F7F4",
        "theme_color": safe_accent,
        "icons": [
            {
                "src": "/icon.svg",
                "sizes": "any",
                "type": "image/svg+xml",
                "purpose": "any maskable"
            }
        ]
    });
    if !description.is_empty() {
        manifest["description"] = description.into();
    }
    let mut res = (StatusCode::OK, manifest.to_string()).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/manifest+json; charset=utf-8"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

fn icon_svg_response(label: &str, accent_color: &str) -> Response {
    let safe_accent = homestead_core::validate_accent_color(accent_color)
        .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
    let initial = label
        .chars()
        .find(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('H');
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">
  <rect width="512" height="512" rx="112" fill="{safe_accent}"/>
  <path d="M116 240 L256 120 L396 240" fill="none" stroke="#E4F1EC" stroke-width="28" stroke-linecap="round" stroke-linejoin="round" opacity="0.35"/>
  <text x="256" y="328" text-anchor="middle" font-family="-apple-system, system-ui, sans-serif" font-size="224" font-weight="700" fill="#FFFFFF">{initial}</text>
</svg>"##
    );
    let mut res = (StatusCode::OK, svg).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("image/svg+xml; charset=utf-8"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// Serves Console static assets or returns 404.
pub async fn fallback(State(hub): State<AppState>, req: Request) -> Response {
    serve_console(&hub, req.uri().path()).unwrap_or_else(|| {
        ApiError(Error::NotFound(format!("nothing at {}", req.uri().path()))).into_response()
    })
}

/// Serves the embedded Admin Console UI at `/`.
pub fn serve_console(hub: &crate::Hub, path: &str) -> Option<Response> {
    if path == "/manifest.webmanifest" {
        let name = hub
            .store
            .setting("homestead_name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Homestead".into());
        let accent = hub
            .store
            .homestead_accent_color()
            .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
        return Some(pwa_manifest_response(
            &name,
            "AI-native AEP backend as a service",
            accent,
        ));
    }
    if path == "/icon.svg" {
        let name = hub
            .store
            .setting("homestead_name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Homestead".into());
        let accent = hub
            .store
            .homestead_accent_color()
            .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
        return Some(icon_svg_response(&name, accent));
    }
    if path == "/apple-touch-icon.png" {
        let mut res = (StatusCode::OK, CONSOLE_APPLE_TOUCH_ICON).into_response();
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return Some(res);
    }
    if let Some(art_bytes) = match path {
        "/console/art/home-hearth.jpg" => Some(CONSOLE_ART_HOME_HEARTH),
        "/console/art/studio-atelier.jpg" => Some(CONSOLE_ART_STUDIO_ATELIER),
        "/console/art/welcome-doorway.jpg" => Some(CONSOLE_ART_WELCOME_DOORWAY),
        _ => None,
    } {
        let mut res = (StatusCode::OK, art_bytes).into_response();
        let h = res.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        h.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        h.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=86400"),
        );
        return Some(res);
    }
    let (body, kind) = match path {
        "/" | "/index.html" => (CONSOLE_HTML, "text/html; charset=utf-8"),
        "/console/app.js" => (CONSOLE_JS, "text/javascript; charset=utf-8"),
        "/console/style.css" => (CONSOLE_CSS, "text/css; charset=utf-8"),
        "/sw.js" => (CONSOLE_SW, "text/javascript; charset=utf-8"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_sdk_types_match_workspace_sdk() {
        let workspace_dts = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../sdk/js/homestead.d.ts");
        if let Ok(expected) = std::fs::read_to_string(&workspace_dts) {
            assert_eq!(
                SDK_TYPES, expected,
                "crates/server/console/homestead.d.ts is out of sync with sdk/js/homestead.d.ts; run `make sync-sdk-types`"
            );
        }
    }
}

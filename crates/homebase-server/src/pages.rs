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

/// The app an app-origin host names: `chores.apps.localhost:8787` → `chores`.
pub fn app_from_host(host: &str) -> Option<&str> {
    match crate::hosts::classify(host) {
        crate::hosts::Host::App(app) => Some(app),
        _ => None,
    }
}

/// The page SDK and CSS served on every app origin at `/_homestead/*`.
pub const SDK_JS: &str = include_str!("../../../sdk/js/homestead.js");
pub const APP_SW_JS: &str = include_str!("../../../sdk/js/app-sw.js");
pub const SDK_TYPES: &str = include_str!("../../../sdk/js/homestead.d.ts");
pub const SDK_UI_CSS: &str = include_str!("../../../sdk/js/ui.css");

/// Returns `SDK_UI_CSS` with the Homestead's validated accent palette applied
/// as `:root` custom properties for both light and dark color schemes.
pub fn ui_css_with_accent(accent_color: &str) -> String {
    let safe_accent = homestead_core::validate_accent_color(accent_color)
        .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
    let (ink, soft, dark, dark_ink, dark_soft) = match safe_accent {
        "#b85437" => ("#893b24", "#faeae5", "#e07a5c", "#f3a38b", "#3a221b"),
        "#25638f" => ("#194769", "#e3eff7", "#5aa0d1", "#8cc2e8", "#1a2e3d"),
        "#6d458a" => ("#4f2f66", "#f0e8f6", "#a87ec7", "#c7a8de", "#2d2038"),
        "#a6631b" => ("#78450f", "#f9efe2", "#d99243", "#ebb576", "#362614"),
        "#3f556b" => ("#2b3c4d", "#e8edf2", "#7c9ab8", "#a4bdd6", "#202b36"),
        _ => ("#1f4f36", "#e4f1ea", "#52a87c", "#7ec9a2", "#1a3025"),
    };
    format!(
        "{SDK_UI_CSS}\n\
         /* Homestead household theme */\n\
         :root {{\n\
           --accent: {safe_accent};\n\
           --accent-ink: {ink};\n\
           --accent-soft: {soft};\n\
         }}\n\
         @media (prefers-color-scheme: dark) {{\n\
           :root:not([data-theme=\"light\"]) {{\n\
             --accent: {dark};\n\
             --accent-ink: {dark_ink};\n\
             --accent-soft: {dark_soft};\n\
           }}\n\
         }}\n\
         :root[data-theme=\"dark\"] {{\n\
           --accent: {dark};\n\
           --accent-ink: {dark_ink};\n\
           --accent-soft: {dark_soft};\n\
         }}\n"
    )
}

pub fn sdk_response(body: impl Into<Body>, content_type: &'static str) -> Response {
    let mut res = (StatusCode::OK, body.into()).into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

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
    "PublishSurfaceOptions",
    "NotifyOptions",
    "Notification",
    "Records",
    "HomesteadError",
    "ShareContent",
    "PageClient",
    "HandlerEvent",
    "Share",
    "HandlerAPI",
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
    "HandlerAiAPI",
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
        Kind::String | Kind::Timestamp => "string".to_string(),
        Kind::Reference { collection } => path_types
            .get(collection)
            .cloned()
            .unwrap_or_else(|| format!("ResourcePath<{}>", serde_json::to_string(collection).unwrap_or_else(|_| "\"\"".into()))),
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
        Kind::Number => "number".to_string(),
        Kind::Bool => "boolean".to_string(),
        Kind::Money => "Money".to_string(),
        Kind::Array { of } => {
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

/// Renders TypeScript interfaces and branded AEP-122 path types for the given
/// collections, intended to follow `SDK_TYPES` (which defines `Resource`,
/// `ResourcePath`, `BlobPath`, and `Money`).
pub fn typescript_for_collections(collections: &[homestead_core::Collection]) -> String {
    use std::collections::{HashMap, HashSet};
    use std::fmt::Write;

    let mut out = String::new();
    out.push_str("// ---- Generated collection types -------------------------------------------\n");
    let mut seen_ifaces: HashSet<String> = HashSet::new();
    let mut resolved: Vec<(&homestead_core::Collection, String, String)> = Vec::new();
    let mut path_types: HashMap<String, String> = HashMap::new();
    path_types.insert("blobs".to_string(), "BlobPath".to_string());

    for coll in collections {
        let base_name = if !coll.type_name.is_empty() {
            &coll.type_name
        } else {
            &coll.name
        };
        let mut iface = to_pascal_case(base_name);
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

    if !resolved.is_empty() {
        out.push('\n');
        for (coll, _, path_alias) in &resolved {
            let _ = writeln!(
                out,
                "export type {path_alias} = ResourcePath<{}>;",
                serde_json::to_string(&coll.name).unwrap_or_else(|_| "\"\"".into())
            );
        }
    }

    for (coll, iface, path_alias) in &resolved {
        out.push('\n');
        if !coll.description.trim().is_empty() {
            let _ = writeln!(out, "/** {} */", sanitize_jsdoc(coll.description.trim()));
        }
        let _ = writeln!(out, "export interface {iface} extends Resource {{");
        let _ = writeln!(out, "  path: {path_alias};");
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
            let _ = writeln!(out, "  {}: {iface};", coll.name);
        }
        out.push_str("}\n");

        out.push_str("\nexport interface CollectionPathMap {\n");
        for (coll, _, path_alias) in &resolved {
            let _ = writeln!(out, "  {}: {path_alias};", coll.name);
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

/// Collects the schemas visible to an app (its manifest collections,
/// scope-referenced collections, plus `people`).
pub fn app_typescript_collections(
    hub: &crate::Hub,
    app_id: &str,
) -> Result<Vec<homestead_core::Collection>, ApiError> {
    use std::collections::HashSet;

    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let manifest = hub.store.manifest(app_id)?;
    if let Some(ref m) = manifest {
        for c in &m.collections {
            if seen.insert(c.name.clone()) {
                out.push(c.clone());
            }
        }
        for perm in &m.permissions {
            if let Some((coll, _)) = perm.split_once(':') {
                if coll != "*" && !seen.contains(coll) {
                    if let Ok(c) = hub.store.collection(coll) {
                        if seen.insert(c.name.clone()) {
                            out.push(c);
                        }
                    }
                }
            }
        }
    }

    if let Ok(app) = hub.store.app(app_id) {
        for scope in &app.scopes {
            if let Some((coll, _)) = scope.split_once(':') {
                if coll == "*" {
                    for c in hub.store.collections()? {
                        if seen.insert(c.name.clone()) {
                            out.push(c);
                        }
                    }
                } else if !seen.contains(coll) {
                    if let Ok(c) = hub.store.collection(coll) {
                        if seen.insert(c.name.clone()) {
                            out.push(c);
                        }
                    }
                }
            }
        }
    }

    if seen.insert("people".to_string()) {
        out.push(homestead_core::schema::people_collection());
    }

    Ok(out)
}

/// Writes workspace-level `.homestead/schema.json`, `.homestead/homestead.d.ts`,
/// `.homestead/modules.d.ts`, and `.mcp.json` at the Homestead workspace root.
pub fn refresh_workspace_metadata(hub: &crate::Hub) {
    if hub.store.is_ephemeral_apps() {
        return;
    }
    let workspace = hub.store.workspace_dir();
    if let Ok(collections) = hub.store.collections() {
        let dts = sdk_typescript(&collections);
        let apps = hub.store.installed_manifests().unwrap_or_default();
        let schema_doc = serde_json::json!({
            "origin": hub.origin(),
            "mcp_url": format!("{}/mcp", hub.origin().trim_end_matches('/')),
            "collections": collections.iter().map(|c| {
                serde_json::json!({
                    "name": c.name,
                    "type_name": c.type_name,
                    "id_prefix": c.id_prefix,
                    "description": c.description,
                    "fields": c.fields,
                })
            }).collect::<Vec<_>>(),
            "apps": apps.iter().map(|m| {
                serde_json::json!({
                    "id": m.id,
                    "display_name": m.display_name,
                    "version": m.version,
                    "permissions": m.permissions,
                    "collections": m.collections.iter().map(|c| &c.name).collect::<Vec<_>>(),
                })
            }).collect::<Vec<_>>(),
        });
        let schema_json = serde_json::to_string_pretty(&schema_doc).unwrap_or_else(|_| "{}".into());
        let _ = homestead_core::app_disk::provision_workspace_metadata(
            &workspace,
            &format!("{schema_json}\n"),
            &dts,
            Some(&hub.origin()),
        );
    }
}

/// Writes `.homestead/homestead.d.ts`, `.homestead/modules.d.ts`, and
/// `tsconfig.json` into a non-ephemeral installed app's live directory on disk,
/// and refreshes workspace-level metadata.
pub fn refresh_app_ide_files(hub: &crate::Hub, app_id: &str) {
    if hub.store.is_ephemeral_apps() {
        return;
    }
    refresh_workspace_metadata(hub);
    let app_dir = hub.store.app_dir(app_id);
    if !app_dir.is_dir() {
        return;
    }
    if let Ok(collections) = app_typescript_collections(hub, app_id) {
        let dts = sdk_typescript(&collections);
        let _ = homestead_core::app_disk::provision_app_ide_files(&app_dir, &dts);
    }
}

/// Refreshes workspace-level metadata and per-app IDE files on disk.
pub fn refresh_all_app_ide_files(hub: &crate::Hub) {
    if hub.store.is_ephemeral_apps() {
        return;
    }
    refresh_workspace_metadata(hub);
    if let Ok(apps) = hub.store.apps() {
        for app in apps.into_iter().filter(|a| a.version.is_some()) {
            let app_dir = hub.store.app_dir(&app.id);
            if app_dir.is_dir() {
                if let Ok(collections) = app_typescript_collections(hub, &app.id) {
                    let dts = sdk_typescript(&collections);
                    let _ = homestead_core::app_disk::provision_app_ide_files(&app_dir, &dts);
                }
            }
        }
    }
}

pub fn pwa_manifest_response(name: &str, description: &str, accent_color: &str) -> Response {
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

pub fn icon_svg_response(label: &str, accent_color: &str) -> Response {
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

const CONSOLE_HTML: &str = include_str!("../console/index.html");
const CONSOLE_JS: &str = include_str!("../console/app.js");
const CONSOLE_CSS: &str = include_str!("../console/style.css");
const CONSOLE_SW: &str = include_str!("../console/sw.js");
pub const CONSOLE_APPLE_TOUCH_ICON: &[u8] = include_bytes!("../console/apple-touch-icon.png");
const CONSOLE_ART_HOME_HEARTH: &[u8] = include_bytes!("../console/art/home-hearth.jpg");
const CONSOLE_ART_STUDIO_ATELIER: &[u8] = include_bytes!("../console/art/studio-atelier.jpg");
const CONSOLE_ART_WELCOME_DOORWAY: &[u8] = include_bytes!("../console/art/welcome-doorway.jpg");

/// The console: the server's own pages for managing Homebase/Homestead, at `/`.
pub fn serve_console(hub: &crate::Hub, path: &str) -> Option<Response> {
    if path == "/manifest.webmanifest" {
        let name = hub
            .store
            .setting("homestead_name")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Your Homestead".into());
        let accent = hub
            .store
            .homestead_accent_color()
            .unwrap_or(homestead_core::DEFAULT_ACCENT_COLOR);
        return Some(pwa_manifest_response(
            &name,
            "Your family's Homestead",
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
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("image/png"),
        );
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
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("image/jpeg"),
        );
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
    fn ui_css_with_accent_injects_validated_palette() {
        let ocean = ui_css_with_accent("#25638f");
        assert!(ocean.contains("--accent: #25638f;"));
        assert!(ocean.contains("--accent-ink: #194769;"));
        assert!(ocean.contains("--accent-soft: #e3eff7;"));
        assert!(ocean.contains("--accent: #5aa0d1;"));

        let fallback = ui_css_with_accent("red; } body { display: none");
        assert!(fallback.contains("--accent: #2f6f4e;"));
        assert!(!fallback.contains("display: none"));
    }
}

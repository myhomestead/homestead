//! Homestead's MCP extension: App Builder tools, sandbox workflows, App Registry
//! discovery, building guide & reference docs, example apps, and slash prompts.

use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use base64::Engine;
use homebase_server::library::{BoxFuture, HomebaseHandle, McpExtension};
use homebase_server::mcp::require_scope;
use homebase_server::Hub;
use homestead_core::{Access, Error, Principal, Result};
use serde_json::{json, Value};
use tower::ServiceExt;

const DOCS: &str = include_str!("../../../docs/apps.md");
const GUIDE: &str = include_str!("../../../docs/building.md");

pub const INSTRUCTIONS: &str = "This is a Homestead: a private household data server and personal backend kept at home. \
Homestead has only `people` and `blobs` built in — apps declare their own schemas (`collections`) and \
can collaborate across shared collections, `ext.<app>` namespaces, and reactive triggers (`triggers` + `homestead.links`). \
You can act in two modes depending on the permissions granted to your connection: \
(1) **Household Assistant**: use `search_records`, `list_records`, `get_record`, `read_blob`, and `list_links` \
to answer questions from the household's real records; use `create_record` / `update_record` on collections \
where direct write was granted. \
(2) **App Builder**: call `read_docs`, `describe_homestead`, and `list_schemas`; start from the closest `get_example` \
(or inspect existing/registry apps with `get_app_files`, `list_registry_apps`, and `get_registry_app_files`). \
The build loop: `create_sandbox`, `sandbox_install`, iterate with `sandbox_patch_files`, prove it works with \
`sandbox_run_handler`, `sandbox_call`, `sandbox_preview`, and `sandbox_open_share`, and run \
`validate_app` until there are no unexpected warnings. Ask for the fewest permissions that work.";

/// Canonical list of MCP tool names served by Homestead.
pub const TOOL_NAMES: &[&str] = &[
    "describe_homebase",
    "list_schemas",
    "create_schema",
    "update_schema",
    "delete_schema",
    "search_records",
    "get_record",
    "read_blob",
    "list_links",
    "create_record",
    "update_record",
    "delete_record",
    "propose_changes",
    "list_operations",
    "get_operation",
    "cancel_operation",
    "list_records",
    "list_groups",
    "list_grants",
    "create_grant",
    "revoke_grant",
    "explain_policy",
    "read_docs",
    "get_example",
    "describe_homestead",
    "validate_app",
    "get_app_files",
    "list_registry_apps",
    "get_registry_app_files",
    "create_sandbox",
    "sandbox_install",
    "sandbox_patch_files",
    "sandbox_run_handler",
    "sandbox_call",
    "sandbox_open_share",
    "sandbox_preview",
];

/// Homestead MCP extension registered on `homebase-server`'s `/mcp` endpoint.
pub struct HomesteadMcpExtension;

fn s<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::invalid(format!("{name} is required")))
}

fn bundle_body(args: &Value) -> Result<Value> {
    let enc = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let mut files = serde_json::Map::new();
    let text = args
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid("files is required: {\"manifest.json\": \"...\"}"))?;
    for (path, content) in text {
        let c = content
            .as_str()
            .ok_or_else(|| Error::invalid(format!("{path} must be text")))?;
        files.insert(path.clone(), enc(c.as_bytes()).into());
    }
    if let Some(bin) = args.get("binary_files").and_then(Value::as_object) {
        for (path, content) in bin {
            files.insert(path.clone(), content.clone());
        }
    }
    Ok(json!({"files": files}))
}

fn encode_bundle_files(
    files: &homestead_core::app::Files,
) -> (serde_json::Map<String, Value>, serde_json::Map<String, Value>) {
    let mut text = serde_json::Map::new();
    let mut bin = serde_json::Map::new();
    for (path, bytes) in files {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                text.insert(path.clone(), Value::String(s.to_string()));
            }
            Err(_) => {
                bin.insert(
                    path.clone(),
                    Value::String(base64::engine::general_purpose::STANDARD.encode(bytes)),
                );
            }
        }
    }
    (text, bin)
}

fn bump_semver_patch(v: &str) -> String {
    let (maj, min, pat) = homestead_core::app::version_key(v);
    format!("{maj}.{min}.{}", pat.saturating_add(1))
}

fn example_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = homestead_core::examples::EXAMPLES
        .iter()
        .map(|(app, _, _)| *app)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("json") => "application/json",
        Some("js") => "text/javascript",
        Some("html") => "text/html",
        Some("css") => "text/css",
        _ => "text/plain",
    }
}

async fn sandbox_request(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    sandbox_request_as(
        hub,
        who,
        sandbox,
        method,
        path,
        body,
        None,
        &serde_json::Map::new(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn sandbox_request_as(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    person: Option<&str>,
    extra: &serde_json::Map<String, Value>,
) -> Result<(u16, Value)> {
    let state = crate::homestead_state(hub);
    let (router, admin_token) = state.sandboxes.open_for(sandbox, who).map_err(|e| e.0)?;
    let token = match person {
        None | Some("admin") | Some("people/sandbox-admin") => admin_token,
        Some(p) => {
            let child = state.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
            child.store.start_session(p, Some("agent test"))?.token
        }
    };
    let path = path.trim_start_matches('/').trim_start_matches("v1/");
    let mut req = Request::builder()
        .method(method)
        .uri(format!("/v1/{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    for (k, v) in extra {
        if let Some(v) = v.as_str() {
            let k = k.to_ascii_lowercase();
            if k != "authorization" && k != "host" {
                req = req.header(k, v);
            }
        }
    }
    let body = match body {
        Some(b) if !b.is_null() => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        _ => Body::empty(),
    };
    let req = req.body(body).map_err(|e| Error::invalid(e.to_string()))?;
    let res = match router.oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = res.status().as_u16();
    let bytes = to_bytes(res.into_body(), 10 * 1024 * 1024)
        .await
        .map_err(|e| Error::Internal(e.to_string()))?;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    Ok((status, value))
}

fn signed_preview(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
) -> Result<String> {
    signed_preview_as(hub, who, sandbox, app, path, None)
}

/// A preview link that signs the page in as the sandbox's admin (or a chosen
/// sandbox person), so it works in a browser straight away.
pub fn signed_preview_as(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
    person: Option<&str>,
) -> Result<String> {
    let state = crate::homestead_state(hub);
    let child = state.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
    let who_path = person
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("people/sandbox-admin");
    let token = child.store.issue_page_token(app, who_path)?;
    Ok(format!(
        "{}{path}#homestead_token={}",
        child.app_origin(app),
        token.token
    ))
}

fn homestead_prompt_list() -> Vec<Value> {
    vec![
        json!({"name": "build_app", "title": "Build a Homestead app",
         "description": "Build and verify a new app for this Homestead in a sandbox",
         "arguments": [{"name": "idea", "description": "What the family wants, in their words", "required": true}]}),
        json!({"name": "change_app", "title": "Change a Homestead app",
         "description": "Modify an installed app and verify it in a sandbox",
         "arguments": [
            {"name": "app", "description": "The app's id", "required": true},
            {"name": "change", "description": "What should be different", "required": true}]}),
        json!({"name": "remix_app", "title": "Remix a Homestead or registry app",
         "description": "Clone an installed or registry app and customize it for your family",
         "arguments": [
            {"name": "source_app", "description": "The installed or registry app id to remix", "required": true},
            {"name": "idea", "description": "How you want to customize or reshape it", "required": true}]}),
    ]
}

impl McpExtension for HomesteadMcpExtension {
    fn server_info_override(&self) -> Option<Value> {
        Some(json!({
            "name": "homestead",
            "title": "Homestead",
            "version": env!("CARGO_PKG_VERSION")
        }))
    }

    fn instructions_override(&self) -> Option<&str> {
        Some(INSTRUCTIONS)
    }

    fn tools(&self, _hb: &HomebaseHandle, _who: &Principal) -> Vec<Value> {
        let files = json!({
            "type": "object",
            "description": "Bundle files by path, as UTF-8 text. Must include manifest.json.",
            "additionalProperties": {"type": "string"}
        });
        let binary = json!({
            "type": "object",
            "description": "Optional binary files by path, base64-encoded (images, fonts).",
            "additionalProperties": {"type": "string"}
        });
        let read_only = json!({
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        });
        let local_write = json!({
            "readOnlyHint": false,
            "destructiveHint": false,
            "openWorldHint": false
        });
        let mut items = vec![
            json!({"name": "read_docs",
             "description": "Read this first. topic \"guide\" (default): how to build a Homestead app, the rules that get proposals approved, common patterns and a checklist. topic \"reference\": the full manifest, handler, page SDK, sharing and API reference.",
             "inputSchema": {"type": "object", "properties": {
                "topic": {"type": "string", "enum": ["guide", "reference"]}}}}),
            json!({"name": "get_example",
             "description": "A complete, working example app to start from: documents, grocery-list, people, receipts, or recipes. Without a name, lists them.",
             "inputSchema": {"type": "object", "properties": {
                "name": {"type": "string", "enum": ["documents", "grocery-list", "people", "receipts", "recipes"]}}}}),
            json!({"name": "describe_homestead",
             "description": "This Homestead's registered collections (people plus app-defined schemas) and installed apps with their permissions, extension namespaces, handlers and surfaces.",
             "inputSchema": {"type": "object", "properties": {}}}),
            json!({"name": "validate_app",
             "description": "Check a bundle against the real Homestead without changing anything. Returns the plain-language permission list, collection impact, and steward notes an admin would see.",
             "inputSchema": {"type": "object", "required": ["files"], "properties": {"files": files, "binary_files": binary}}}),
            json!({"name": "create_sandbox",
             "description": "Make a throwaway Homestead with sample data for people and registered collections. Returns its id. Lasts 2 hours after last use.",
             "inputSchema": {"type": "object", "properties": {
                "copy_apps": {"type": "boolean", "description": "Install the real Homestead's apps (code only). Default true."},
                "sample_data": {"type": "boolean", "description": "Default true."},
                "ai_mode": {"type": "string", "enum": ["stub", "live"], "description": "AI mode inside the sandbox: \"stub\" (default, offline deterministic) or \"live\" (capped at 5 calls)."}}}}),
            json!({"name": "get_app_files",
             "description": "Read an installed app's manifest and bundle files (UTF-8 text files and base64 binary files). Pass sandbox to read an app from a sandbox instead of the real Homestead.",
             "inputSchema": {"type": "object", "required": ["app"], "properties": {
                "app": {"type": "string", "description": "App id (e.g. grocery-list or apps/grocery-list)."},
                "sandbox": {"type": "string", "description": "Optional sandbox id to read the app bundle from instead of the real Homestead."}}}}),
            json!({"name": "list_registry_apps",
             "description": "List apps available in the configured GitHub App Registries (with offline built-in fallback), including id, display_name, summary, category, collections, and version.",
             "inputSchema": {"type": "object", "properties": {}}}),
            json!({"name": "get_registry_app_files",
             "description": "Download and SHA-256 verify a web app bundle from the configured GitHub App Registry (or built-in fallback) so you can inspect or remix it.",
             "inputSchema": {"type": "object", "required": ["id"], "properties": {
                "id": {"type": "string", "description": "Registry app id."}}}}),
            json!({"name": "sandbox_install",
             "description": "Install or upgrade an app in a sandbox. Bump the version for each new install.",
             "inputSchema": {"type": "object", "required": ["sandbox", "files"], "properties": {
                "sandbox": {"type": "string"}, "files": files, "binary_files": binary}}}),
            json!({"name": "sandbox_patch_files",
             "description": "Incrementally update or delete specific files of an app already installed in a sandbox, auto-bumping the patch version in manifest.json when needed, and reinstall it.",
             "inputSchema": {"type": "object", "required": ["sandbox", "app"], "properties": {
                "sandbox": {"type": "string"},
                "app": {"type": "string", "description": "Installed app id inside the sandbox."},
                "files": {"type": "object", "description": "Text files to add or replace by path.", "additionalProperties": {"type": "string"}},
                "binary_files": binary,
                "delete": {"type": "array", "items": {"type": "string"}, "description": "File paths to remove from the bundle."},
                "bump_version": {"type": "boolean", "description": "Automatically bump the semver patch version in manifest.json if not already raised (default true)."}}}}),
            json!({"name": "sandbox_run_handler",
             "description": "Run one of an installed app's handlers in a sandbox and get its result, logs or error.",
             "inputSchema": {"type": "object", "required": ["sandbox", "app", "handler"], "properties": {
                "sandbox": {"type": "string"}, "app": {"type": "string"}, "handler": {"type": "string"},
                "input": {"description": "Passed as event.input."}}}}),
            json!({"name": "sandbox_call",
             "description": "Call the sandbox's HTTP API as its admin, e.g. GET types, GET people, GET apps/{id}/runs, GET shares.",
             "inputSchema": {"type": "object", "required": ["sandbox", "method", "path"], "properties": {
                "sandbox": {"type": "string"}, "method": {"type": "string", "enum": ["GET", "POST", "PATCH", "DELETE"]},
                "path": {"type": "string", "description": "After /v1/, e.g. types or people?order_by=display_name"},
                "body": {},
                "as": {"type": "string", "description": "Act as one of the sandbox's people, e.g. people/sam (a member) or people/june (a guest). Default: the sandbox admin."},
                "headers": {"type": "object", "description": "Extra headers, such as If-Match or X-Homestead-Schema-Version", "additionalProperties": {"type": "string"}}}}}),
            json!({"name": "sandbox_open_share",
             "description": "A link that opens a shared page in the sandbox as a guest would see it, signed in as that guest.",
             "inputSchema": {"type": "object", "required": ["sandbox", "share", "person"], "properties": {
                "sandbox": {"type": "string"}, "share": {"type": "string", "description": "shares/<id>"},
                "person": {"type": "string", "description": "A person it's shared with, e.g. people/june"}}}}),
            json!({"name": "sandbox_preview",
             "description": "Fetch one of an app's pages from the sandbox (raw, no JavaScript run), plus a link that opens it in a browser already signed in, with the page's API calls going to the sandbox.",
             "inputSchema": {"type": "object", "required": ["sandbox", "app"], "properties": {
                "sandbox": {"type": "string"}, "app": {"type": "string"}, "path": {"type": "string", "description": "Default: the entry page."},
                "as": {"type": "string", "description": "Optional sandbox person for the signed preview link, e.g. people/sandbox-admin (default), people/sam (member), or people/june (guest)."}}}}),
        ];
        for item in &mut items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let is_read_only = matches!(
                name,
                "read_docs"
                    | "get_example"
                    | "describe_homestead"
                    | "validate_app"
                    | "get_app_files"
                    | "list_registry_apps"
                    | "get_registry_app_files"
            );
            item["annotations"] = if is_read_only {
                read_only.clone()
            } else {
                local_write.clone()
            };
        }
        items
    }

    fn call_tool<'a>(
        &'a self,
        hb: &'a HomebaseHandle,
        who: &'a Principal,
        name: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Option<Result<Value>>> {
        Box::pin(async move {
            let hub = hb.hub();
            let res: Result<Value> = match name {
                "read_docs" => Ok(Value::String(
                    match args.get("topic").and_then(Value::as_str) {
                        Some("reference") => DOCS,
                        _ => GUIDE,
                    }
                    .to_string(),
                )),
                "get_example" => match args.get("name").and_then(Value::as_str) {
                    None => Ok(json!({
                        "examples": example_names(),
                    })),
                    Some(name) => {
                        let files: serde_json::Map<String, Value> =
                            homestead_core::examples::EXAMPLES
                                .iter()
                                .filter(|(app, _, _)| *app == name)
                                .map(|(_, path, text)| {
                                    (path.to_string(), Value::String(text.to_string()))
                                })
                                .collect();
                        if files.is_empty() {
                            Err(Error::NotFound(format!("no example called {name}")))
                        } else {
                            Ok(json!({
                                "name": name,
                                "files": files,
                                "note": "Change the id, display_name and description before installing your own version."
                            }))
                        }
                    }
                },
                "describe_homestead" => (|| {
                    let has_schema_read = require_scope(who, "schema:read").is_ok();
                    let all_collections = hub.store.collections()?;
                    let collections: Vec<_> = if has_schema_read {
                        all_collections
                    } else {
                        let readable: Vec<_> = all_collections
                            .into_iter()
                            .filter(|c| who.can(Access::Read, &c.name))
                            .collect();
                        if readable.is_empty() {
                            return Err(Error::PermissionDenied(
                                "this token needs schema:read or collection read access".into(),
                            ));
                        }
                        readable
                    };
                    let apps: Vec<Value> = if has_schema_read {
                        hub.store
                            .installed_manifests()?
                            .into_iter()
                            .map(|m| {
                                let disk = hub.store.app_disk_status(&m.id).ok();
                                json!({
                                    "id": m.id,
                                    "display_name": m.display_name,
                                    "version": m.version,
                                    "schema_version": m.schema_version,
                                    "collections": m.collections,
                                    "permissions": m.permissions,
                                    "extensions": m.namespaces(),
                                    "handlers": m.handlers,
                                    "surfaces": m.surfaces,
                                    "disk_path": disk.as_ref().map(|d| d.disk_path.clone()),
                                    "modified_on_disk": disk.as_ref().map(|d| d.modified_on_disk).unwrap_or(false),
                                    "manifest_changed": disk.as_ref().map(|d| d.manifest_changed).unwrap_or(false),
                                })
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let permissions: Vec<Value> = collections
                        .iter()
                        .map(|c| {
                            json!({
                                "collection": c.name,
                                "can_read": who.can(Access::Read, &c.name),
                                "can_write": who.can(Access::Write, &c.name),
                            })
                        })
                        .collect();
                    Ok(json!({
                        "homestead": hub.store.setting("homestead_name")?,
                        "workspace_dir": hub.store.workspace_dir().to_string_lossy(),
                        "apps_dir": hub.store.apps_dir().to_string_lossy(),
                        "collections": collections,
                        "core_types": collections,
                        "permissions": permissions,
                        "can_read_blobs": who.can(Access::Read, "blobs"),
                        "can_build": has_schema_read,
                        "service_scopes": homestead_core::auth::SERVICE_SCOPES,
                        "installed_apps": apps,
                        "you": who.path(),
                    }))
                })(),
                "validate_app" => (|| {
                    require_scope(who, "schema:read")?;
                    let files = homestead_core::app::decode_files(&bundle_body(args)?)?;
                    serde_json::to_value(hub.store.preview_install(&files)?)
                        .map_err(|e| Error::Internal(e.to_string()))
                })(),
                "create_sandbox" => (|| {
                    let copy = args
                        .get("copy_apps")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let sample = args
                        .get("sample_data")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let ai_mode = match args.get("ai_mode") {
                        None | Some(Value::Null) => "stub",
                        Some(v) => v.as_str().ok_or_else(|| {
                            Error::invalid("ai_mode must be \"stub\" or \"live\"")
                        })?,
                    };
                    let mut out =
                        crate::sandboxes::make(hub, who, copy, sample, ai_mode).map_err(|e| e.0)?;
                    if let Some(o) = out.as_object_mut() {
                        o.remove("token");
                    }
                    Ok(out)
                })(),
                "sandbox_install" => async {
                    let sandbox = s(args, "sandbox")?;
                    let (status, body) = sandbox_request(
                        hub,
                        who,
                        sandbox,
                        "POST",
                        "apps:install",
                        Some(bundle_body(args)?),
                    )
                    .await?;
                    if status != 200 {
                        return Err(Error::invalid(format!(
                            "install failed: {}",
                            body["detail"].as_str().unwrap_or(&body.to_string())
                        )));
                    }
                    let app = body["id"].as_str().unwrap_or_default().to_string();
                    let mut out = json!({"installed": body});
                    if let Ok(url) = signed_preview(hub, who, sandbox, &app, "/") {
                        out["preview_url"] = url.into();
                    }
                    Ok(out)
                }
                .await,
                "get_app_files" => (|| {
                    require_scope(who, "schema:read")?;
                    let raw_app = s(args, "app")?;
                    let app_id = raw_app.strip_prefix("apps/").unwrap_or(raw_app).trim();
                    let (files, manifest) = if let Some(sb) = args
                        .get("sandbox")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                    {
                        let state = crate::homestead_state(hub);
                        let child = state.sandboxes.hub_for(sb, who).map_err(|e| e.0)?;
                        (child.store.app_bundle(app_id)?, child.store.manifest(app_id)?)
                    } else {
                        (hub.store.app_bundle(app_id)?, hub.store.manifest(app_id)?)
                    };
                    let (text_files, binary_files) = encode_bundle_files(&files);
                    let mut out = json!({
                        "id": app_id,
                        "version": manifest.as_ref().map(|m| m.version.clone()),
                        "manifest": manifest,
                        "files": text_files,
                    });
                    if !binary_files.is_empty() {
                        out["binary_files"] = Value::Object(binary_files);
                    }
                    Ok(out)
                })(),
                "list_registry_apps" => async {
                    require_scope(who, "schema:read")?;
                    let (sources, catalog) = crate::registry::load_catalog(hub)
                        .await
                        .map_err(|e| e.0)?;
                    let apps: Vec<Value> = catalog
                        .apps
                        .into_iter()
                        .map(|item| {
                            let e = item.entry;
                            json!({
                                "id": e.id,
                                "display_name": e.display_name,
                                "kind": e.kind,
                                "summary": e.summary,
                                "category": e.category,
                                "tags": e.tags,
                                "collections": e.collections,
                                "version": e.version,
                                "author": e.author,
                                "registry_source": item.registry_source,
                            })
                        })
                        .collect();
                    Ok(json!({
                        "sources": sources,
                        "offline": catalog.offline,
                        "apps": apps,
                    }))
                }
                .await,
                "get_registry_app_files" => async {
                    require_scope(who, "schema:read")?;
                    let id = s(args, "id")?;
                    let (entry, files, manifest) = crate::registry::load_verified_bundle(hub, id)
                        .await
                        .map_err(|e| e.0)?;
                    let (text_files, binary_files) = encode_bundle_files(&files);
                    let mut out = json!({
                        "entry": entry,
                        "manifest": manifest,
                        "files": text_files,
                    });
                    if !binary_files.is_empty() {
                        out["binary_files"] = Value::Object(binary_files);
                    }
                    Ok(out)
                }
                .await,
                "sandbox_patch_files" => async {
                    let sandbox = s(args, "sandbox")?;
                    let raw_app = s(args, "app")?;
                    let app_id = raw_app.strip_prefix("apps/").unwrap_or(raw_app).trim();
                    let state = crate::homestead_state(hub);
                    let child = state.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
                    let mut bundle = child.store.app_bundle(app_id)?;
                    let old_version = child
                        .store
                        .manifest(app_id)?
                        .map(|m| m.version)
                        .unwrap_or_else(|| "0.1.0".into());

                    if let Some(deletes) = args.get("delete").and_then(Value::as_array) {
                        for p in deletes {
                            let path = p
                                .as_str()
                                .ok_or_else(|| Error::invalid("delete entries must be strings"))?;
                            bundle.remove(path);
                        }
                    }
                    if let Some(map) = args.get("files").and_then(Value::as_object) {
                        for (k, v) in map {
                            let text = v.as_str().ok_or_else(|| {
                                Error::invalid(format!("files.{k} must be a string"))
                            })?;
                            bundle.insert(k.clone(), text.as_bytes().to_vec());
                        }
                    }
                    if let Some(map) = args.get("binary_files").and_then(Value::as_object) {
                        for (k, v) in map {
                            let b64 = v.as_str().ok_or_else(|| {
                                Error::invalid(format!("binary_files.{k} must be base64"))
                            })?;
                            let bytes = base64::engine::general_purpose::STANDARD
                                .decode(b64)
                                .map_err(|_| {
                                    Error::invalid(format!("binary_files.{k} isn't valid base64"))
                                })?;
                            bundle.insert(k.clone(), bytes);
                        }
                    }

                    let bump = args
                        .get("bump_version")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if bump {
                        if let Some(manifest_bytes) = bundle.get("manifest.json") {
                            if let Ok(mut manifest_json) =
                                serde_json::from_slice::<Value>(manifest_bytes)
                            {
                                let new_ver = manifest_json
                                    .get("version")
                                    .and_then(Value::as_str)
                                    .unwrap_or(&old_version);
                                if homestead_core::app::version_key(new_ver)
                                    <= homestead_core::app::version_key(&old_version)
                                {
                                    manifest_json["version"] =
                                        json!(bump_semver_patch(&old_version));
                                    let pretty = serde_json::to_vec_pretty(&manifest_json)
                                        .map_err(|e| Error::Internal(e.to_string()))?;
                                    bundle.insert("manifest.json".into(), pretty);
                                }
                            }
                        }
                    }

                    let mut encoded = serde_json::Map::new();
                    for (k, bytes) in &bundle {
                        encoded.insert(
                            k.clone(),
                            json!(base64::engine::general_purpose::STANDARD.encode(bytes)),
                        );
                    }
                    let body = json!({ "files": encoded });
                    let (_, mut out) = sandbox_request(
                        hub,
                        who,
                        sandbox,
                        "POST",
                        "apps:install",
                        Some(body),
                    )
                    .await?;
                    let installed_id = out
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or(app_id)
                        .to_string();
                    if let Ok(url) = signed_preview_as(hub, who, sandbox, &installed_id, "/", None)
                    {
                        out["preview_url"] = url.into();
                    }
                    Ok(out)
                }
                .await,
                "sandbox_run_handler" => async {
                    let sandbox = s(args, "sandbox")?;
                    let body = json!({
                        "handler": s(args, "handler")?,
                        "input": args.get("input").cloned().unwrap_or(Value::Null)
                    });
                    let (_, run) = sandbox_request(
                        hub,
                        who,
                        sandbox,
                        "POST",
                        &format!("apps/{}:runHandler", s(args, "app")?),
                        Some(body),
                    )
                    .await?;
                    Ok(run)
                }
                .await,
                "sandbox_call" => async {
                    let method = s(args, "method")?.to_ascii_uppercase();
                    if !matches!(method.as_str(), "GET" | "POST" | "PATCH" | "DELETE") {
                        return Err(Error::invalid("method must be GET, POST, PATCH or DELETE"));
                    }
                    let headers = args
                        .get("headers")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    let person = args.get("as").and_then(Value::as_str);
                    let (status, body) = sandbox_request_as(
                        hub,
                        who,
                        s(args, "sandbox")?,
                        &method,
                        s(args, "path")?,
                        args.get("body").cloned(),
                        person,
                        &headers,
                    )
                    .await?;
                    Ok(json!({"status": status, "body": body}))
                }
                .await,
                "sandbox_preview" => async {
                    let sandbox = s(args, "sandbox")?;
                    let app = s(args, "app")?;
                    let as_person = args.get("as").and_then(Value::as_str);
                    let state = crate::homestead_state(hub);
                    let (router, _) = state.sandboxes.open_for(sandbox, who).map_err(|e| e.0)?;
                    let path = args.get("path").and_then(Value::as_str).unwrap_or("/");
                    let path = if path.starts_with('/') {
                        path.to_string()
                    } else {
                        format!("/{path}")
                    };
                    let origin = hub.origin();
                    let (_scheme, host) =
                        origin.split_once("://").unwrap_or(("http", origin.as_str()));
                    let bare_host = host.split('/').next().unwrap_or(host);
                    let req = Request::builder()
                        .uri(&path)
                        .header(header::HOST, format!("{app}.apps.{bare_host}"))
                        .body(Body::empty())
                        .map_err(|e| Error::invalid(e.to_string()))?;
                    let res = match router.oneshot(req).await {
                        Ok(r) => r,
                        Err(never) => match never {},
                    };
                    let status = res.status().as_u16();
                    let content_type = res
                        .headers()
                        .get(header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024)
                        .await
                        .map_err(|e| Error::Internal(e.to_string()))?;
                    Ok(json!({
                        "status": status,
                        "content_type": content_type,
                        "content": String::from_utf8_lossy(&bytes),
                        "url": signed_preview_as(hub, who, sandbox, app, &path, as_person)
                            .unwrap_or_else(|_| format!("{}/", hub.origin())),
                    }))
                }
                .await,
                "sandbox_open_share" => (|| {
                    let sandbox = s(args, "sandbox")?;
                    let share = s(args, "share")?;
                    let sid = share.strip_prefix("shares/").unwrap_or(share);
                    let person = s(args, "person")?;
                    let state = crate::homestead_state(hub);
                    let child = state.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
                    let sh = child.store.share(sid)?;
                    if !sh.open_to(person) {
                        return Err(Error::invalid(format!(
                            "{share} isn't shared with {person}"
                        )));
                    }
                    let app = sh.app.strip_prefix("apps/").unwrap_or(&sh.app).to_string();
                    let page = child
                        .store
                        .manifest(&app)?
                        .and_then(|m| m.surfaces.into_iter().find(|x| x.id == sh.surface))
                        .map(|x| x.page)
                        .ok_or_else(|| Error::NotFound("that surface is gone".into()))?;
                    let token = child.store.issue_share_token(sid, person)?;
                    Ok(json!({
                        "url": format!("{}/{page}?share={sid}#homestead_token={}", child.app_origin(&app), token.token),
                        "note": "Opens the shared page as that guest would see it. The link works for 2 hours.",
                    }))
                })(),
                _ => return None,
            };
            Some(res)
        })
    }

    fn resources(&self, _hb: &HomebaseHandle, _who: &Principal) -> Vec<Value> {
        let mut out = vec![
            json!({
                "uri": "homestead://docs/guide",
                "name": "Building guide",
                "mimeType": "text/markdown",
                "description": "How to build a Homestead app: the loop, rules, patterns and a checklist"
            }),
            json!({
                "uri": "homestead://docs/reference",
                "name": "App reference",
                "mimeType": "text/markdown",
                "description": "Manifest, handlers, page SDK, sharing and the API"
            }),
        ];
        for (app, path, _) in homestead_core::examples::EXAMPLES {
            out.push(json!({
                "uri": format!("homestead://examples/{app}/{path}"),
                "name": format!("{app}/{path}"),
                "mimeType": mime_for(path)
            }));
        }
        out
    }

    fn read_resource(
        &self,
        _hb: &HomebaseHandle,
        _who: &Principal,
        uri: &str,
    ) -> Option<std::result::Result<(String, String), String>> {
        match uri {
            "homestead://docs/guide" => Some(Ok(("text/markdown".into(), GUIDE.into()))),
            "homestead://docs/reference" => Some(Ok(("text/markdown".into(), DOCS.into()))),
            _ => {
                let rest = uri.strip_prefix("homestead://examples/")?;
                let (app, path) = rest.split_once('/')?;
                homestead_core::examples::EXAMPLES
                    .iter()
                    .find(|(a, p, _)| *a == app && *p == path)
                    .map(|(_, p, text)| Ok((mime_for(p).into(), (*text).into())))
            }
        }
    }

    fn prompts(&self, _hb: &HomebaseHandle, _who: &Principal) -> Vec<Value> {
        homestead_prompt_list()
    }

    fn get_prompt(
        &self,
        _hb: &HomebaseHandle,
        _who: &Principal,
        name: &str,
        args: &Value,
    ) -> Option<Value> {
        let arg = |k: &str| {
            args.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let text = match name {
            "build_app" => format!(
                "Build this for our Homestead: {}\n\nFollow the building guide (read_docs) step by step: inspect describe_homestead and list_schemas (apps declare their own collections in manifest.json; only people and blobs are built in), start from the closest example or registry app (get_example / list_registry_apps), build and test in a sandbox (as a member and a guest too), fix every review warning with validate_app, and share the sandbox preview link and permission list.",
                arg("idea")
            ),
            "change_app" => format!(
                "Change the installed app \"{}\": {}\n\nFirst call get_app_files for \"{}\" to inspect its actual manifest and source files, plus read_docs, describe_homestead, and list_schemas. Create a sandbox (copy_apps: true), iterate cleanly with sandbox_patch_files (which auto-bumps the patch version) and sandbox_preview, run validate_app until there are no unexpected warnings, and share the preview link and summary of changes.",
                arg("app"),
                arg("change"),
                arg("app")
            ),
            "remix_app" => {
                let source = arg("source_app");
                let idea = arg("idea");
                format!(
                    "Remix the app \"{source}\": {idea}\n\nFork this as a separate app with a fresh lowercase id and set manifest.remixed_from to record its origin. First load its source bundle with get_app_files (if installed) or get_registry_app_files (if from the registry), plus read_docs, describe_homestead, and list_schemas. Build and verify the remixed app in a sandbox (create_sandbox, sandbox_install / sandbox_patch_files, sandbox_preview as admin/member/guest), run validate_app, and share the preview link and permissions."
                )
            }
            _ => return None,
        };
        let list = homestead_prompt_list();
        let desc = list.iter().find(|p| p["name"] == name)?["description"].clone();
        Some(json!({
            "description": desc,
            "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
        }))
    }
}

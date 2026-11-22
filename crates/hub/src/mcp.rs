//! An MCP server for builder agents, at `POST /mcp` (Streamable HTTP,
//! JSON responses). Agents authenticate with an app token, usually one with
//! `schema:read`, `sandboxes:write` and `proposals:write`.
//!
//! The loop it supports: read the docs and the Homestead's shape, make a
//! sandbox, install and run an app there against sample data, preview its
//! pages, then propose it for real. Agents never install on the real
//! Homestead; an admin approves the proposal.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use homestead_core::{Access, Error, ListParams, Principal, Resource, Result};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::auth::require;
use crate::{ops, sandboxes, AppState, Hub};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DOCS: &str = include_str!("../../../docs/apps.md");
const GUIDE: &str = include_str!("../../../docs/building.md");

const INSTRUCTIONS: &str = "This is a Homestead: a family's data and small apps, kept at home. \
You build apps for them in a sandbox with sample data and propose installs; an admin approves. \
Before building, call `read_docs` (the building guide: how to work, rules, patterns and a checklist) \
and `describe_homestead`, and start from the closest `get_example`. The loop: `create_sandbox`, \
`sandbox_install`, then prove it works with `sandbox_run_handler`, `sandbox_call` (also `as` a member \
and a guest), `sandbox_preview` and `sandbox_open_share`; `validate_app` until the steward has no \
warnings; show the person the preview link and what the app may do; then `propose_app` and \
`get_proposal`. Ask for the fewest permissions that work, and never install for real yourself.";

fn tools() -> Value {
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
    json!([
        {"name": "read_docs",
         "description": "Read this first. topic \"guide\" (default): how to build a Homestead app, the rules that get proposals approved, common patterns and a checklist. topic \"reference\": the full manifest, handler, page SDK, sharing and API reference.",
         "inputSchema": {"type": "object", "properties": {
            "topic": {"type": "string", "enum": ["guide", "reference"]}}}},
        {"name": "get_example",
         "description": "A complete, working example app to start from: grocery-list (a shared list page on tasks), weekly-digest (a scheduled handler that shares a page with guests and messages them), receipt-tagger (a trigger that adds the app's own fields, and a page that runs a handler). Without a name, lists them.",
         "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string", "enum": ["grocery-list", "weekly-digest", "receipt-tagger"]}}}},
        {"name": "describe_homestead",
         "description": "This Homestead's core types and their fields, and the installed apps with their permissions, extension namespaces, handlers and surfaces.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_records",
         "description": "List real records your token may read (often none). Prefer sandbox_call for building.",
         "inputSchema": {"type": "object", "required": ["collection"], "properties": {
            "collection": {"type": "string"}, "filter": {"type": "string", "description": "CEL, e.g. merchant == \"Costco\""},
            "order_by": {"type": "string"}, "max_page_size": {"type": "integer"}}}},
        {"name": "validate_app",
         "description": "Check a bundle against the real Homestead without changing anything. Returns the plain-language permission list an admin would see.",
         "inputSchema": {"type": "object", "required": ["files"], "properties": {"files": files, "binary_files": binary}}},
        {"name": "create_sandbox",
         "description": "Make a throwaway Homestead with sample data (4 people, events, receipts, transactions, photos, documents). Returns its id. Lasts 2 hours after last use.",
         "inputSchema": {"type": "object", "properties": {
            "copy_apps": {"type": "boolean", "description": "Install the real Homestead's apps (code only). Default true."},
            "sample_data": {"type": "boolean", "description": "Default true."}}}},
        {"name": "sandbox_install",
         "description": "Install or upgrade an app in a sandbox. Bump the version for each new install.",
         "inputSchema": {"type": "object", "required": ["sandbox", "files"], "properties": {
            "sandbox": {"type": "string"}, "files": files, "binary_files": binary}}},
        {"name": "sandbox_run_handler",
         "description": "Run one of an installed app's handlers in a sandbox and get its result, logs or error.",
         "inputSchema": {"type": "object", "required": ["sandbox", "app", "handler"], "properties": {
            "sandbox": {"type": "string"}, "app": {"type": "string"}, "handler": {"type": "string"},
            "input": {"description": "Passed as event.input."}}}},
        {"name": "sandbox_call",
         "description": "Call the sandbox's HTTP API as its admin, e.g. GET receipts?filter=..., GET apps/{id}/runs, GET shares, GET notifications.",
         "inputSchema": {"type": "object", "required": ["sandbox", "method", "path"], "properties": {
            "sandbox": {"type": "string"}, "method": {"type": "string", "enum": ["GET", "POST", "PATCH", "DELETE"]},
            "path": {"type": "string", "description": "After /v1/, e.g. receipts?order_by=-purchase_time"},
            "body": {},
            "as": {"type": "string", "description": "Act as one of the sandbox's people, e.g. people/sam (a member) or people/june (a guest). Default: the sandbox admin."},
            "headers": {"type": "object", "description": "Extra headers, such as If-Match", "additionalProperties": {"type": "string"}}}}},
        {"name": "sandbox_open_share",
         "description": "A link that opens a shared page in the sandbox as a guest would see it, signed in as that guest.",
         "inputSchema": {"type": "object", "required": ["sandbox", "share", "person"], "properties": {
            "sandbox": {"type": "string"}, "share": {"type": "string", "description": "shares/<id>"},
            "person": {"type": "string", "description": "A person it's shared with, e.g. people/june"}}}},
        {"name": "sandbox_preview",
         "description": "Fetch one of an app's pages from the sandbox (raw, no JavaScript run), plus a link that opens it in a browser already signed in, with the page's API calls going to the sandbox.",
         "inputSchema": {"type": "object", "required": ["sandbox", "app"], "properties": {
            "sandbox": {"type": "string"}, "app": {"type": "string"}, "path": {"type": "string", "description": "Default: the entry page."}}}},
        {"name": "propose_app",
         "description": "Propose installing or upgrading the app on the real Homestead. An admin reviews and approves it.",
         "inputSchema": {"type": "object", "required": ["title", "files"], "properties": {
            "title": {"type": "string"}, "summary": {"type": "string", "description": "What it does and why, for the admin."},
            "files": files, "binary_files": binary}}},
        {"name": "propose_changes",
         "description": "Propose record changes on the real Homestead: [{op: create, collection, id?, body} | {op: update, path, patch} | {op: delete, path}].",
         "inputSchema": {"type": "object", "required": ["title", "changes"], "properties": {
            "title": {"type": "string"}, "summary": {"type": "string"}, "changes": {"type": "array", "items": {"type": "object"}}}}},
        {"name": "get_proposal",
         "description": "See a proposal's state: open, applied, rejected (with the reason), failed or reverted.",
         "inputSchema": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}}
    ])
}

fn rpc_ok(id: Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: Value, code: i64, message: &str) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

/// `POST /mcp`
pub async fn handle(
    State(hub): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let who = match require(&hub, &headers) {
        Ok(w) => w,
        // Points MCP clients at how to sign in.
        Err(e) if e.0.is_unauthenticated() => return crate::oauth::challenge(&hub, &headers, e),
        Err(e) => return e.into_response(),
    };
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return rpc_err(Value::Null, -32700, "parse error");
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let Some(id) = id else {
        // A notification, such as notifications/initialized.
        return StatusCode::ACCEPTED.into_response();
    };
    match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = if PROTOCOL_VERSIONS.contains(&asked) {
                asked
            } else {
                PROTOCOL_VERSIONS[0]
            };
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {"listChanged": false},
                        "resources": {"listChanged": false},
                        "prompts": {"listChanged": false},
                    },
                    "serverInfo": {"name": "homestead", "title": "Homestead", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": INSTRUCTIONS,
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, json!({"tools": tools()})),
        "resources/list" => rpc_ok(id, json!({"resources": resources()})),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match read_resource(uri) {
                Some((mime, text)) => rpc_ok(
                    id,
                    json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}),
                ),
                None => rpc_err(id, -32002, &format!("no resource {uri}")),
            }
        }
        "prompts/list" => rpc_ok(id, json!({"prompts": prompts()})),
        "prompts/get" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match prompt(name, &args) {
                Some(p) => rpc_ok(id, p),
                None => rpc_err(id, -32602, &format!("no prompt {name}")),
            }
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let result = call_tool(&hub, &who, &name, &args).await;
            let (text, is_error) = match result {
                Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                Err(e) => (e.to_string(), true),
            };
            rpc_ok(
                id,
                json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
            )
        }
        _ => rpc_err(id, -32601, &format!("no method {method}")),
    }
}

fn s<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::invalid(format!("{name} is required")))
}

/// Text files plus optional base64 files, as the API's bundle format.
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

fn require_scope(who: &Principal, scope: &str) -> Result<()> {
    let ok = who.is_admin()
        || matches!(who, Principal::App { scopes, .. } if scopes.iter().any(|s| s == scope));
    if ok {
        Ok(())
    } else {
        Err(Error::PermissionDenied(format!(
            "this token needs the {scope} scope"
        )))
    }
}

/// Sends a request to a sandbox's API as its admin.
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

/// Like `sandbox_request`, optionally as one of the sandbox's people
/// (`people/sam`) and with extra headers such as `If-Match`.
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
    let (router, admin_token) = hub.sandboxes.open_for(sandbox, who).map_err(|e| e.0)?;
    let token = match person {
        None | Some("admin") | Some("people/sandbox-admin") => admin_token,
        Some(p) => {
            let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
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

async fn call_tool(hub: &Arc<Hub>, who: &Principal, name: &str, args: &Value) -> Result<Value> {
    match name {
        "read_docs" => Ok(Value::String(
            match args.get("topic").and_then(Value::as_str) {
                Some("reference") => DOCS,
                _ => GUIDE,
            }
            .to_string(),
        )),
        "get_example" => match args.get("name").and_then(Value::as_str) {
            None => Ok(json!({"examples": example_names()})),
            Some(name) => {
                let files: serde_json::Map<String, Value> = crate::examples::EXAMPLES
                    .iter()
                    .filter(|(app, _, _)| *app == name)
                    .map(|(_, path, text)| (path.to_string(), Value::String(text.to_string())))
                    .collect();
                if files.is_empty() {
                    return Err(Error::NotFound(format!("no example called {name}")));
                }
                Ok(json!({"name": name, "files": files,
                    "note": "Change the id, display_name and description before installing your own version."}))
            }
        },
        "describe_homestead" => {
            require_scope(who, "schema:read")?;
            let apps: Vec<Value> = hub
                .store
                .installed_manifests()?
                .into_iter()
                .map(|m| {
                    json!({
                        "id": m.id, "display_name": m.display_name, "version": m.version,
                        "permissions": m.permissions, "extensions": m.namespaces(),
                        "handlers": m.handlers, "surfaces": m.surfaces,
                    })
                })
                .collect();
            Ok(json!({
                "homestead": hub.store.setting("homestead_name")?,
                "core_types": homestead_core::collections(),
                "service_scopes": homestead_core::auth::SERVICE_SCOPES,
                "installed_apps": apps,
                "you": who.path(),
            }))
        }
        "list_records" => {
            let page = ops::list(
                hub,
                who,
                s(args, "collection")?,
                ListParams {
                    filter: args
                        .get("filter")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    order_by: args
                        .get("order_by")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    max_page_size: args.get("max_page_size").and_then(Value::as_i64),
                    ..Default::default()
                },
            )?;
            Ok(
                json!({"results": page.results.iter().map(Resource::to_json).collect::<Vec<_>>(), "next_page_token": page.next_page_token}),
            )
        }
        "validate_app" => {
            let files = homestead_core::app::decode_files(&bundle_body(args)?)?;
            serde_json::to_value(hub.store.preview_install(&files)?)
                .map_err(|e| Error::Internal(e.to_string()))
        }
        "create_sandbox" => {
            let copy = args
                .get("copy_apps")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let sample = args
                .get("sample_data")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let mut out = sandboxes::make(hub, who, copy, sample).map_err(|e| e.0)?;
            if let Some(o) = out.as_object_mut() {
                // Tools act in the sandbox for you; the token stays here.
                o.remove("token");
            }
            Ok(out)
        }
        "sandbox_install" => {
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
        "sandbox_run_handler" => {
            let sandbox = s(args, "sandbox")?;
            let body = json!({"handler": s(args, "handler")?, "input": args.get("input").cloned().unwrap_or(Value::Null)});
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
        "sandbox_call" => {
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
        "sandbox_preview" => {
            let sandbox = s(args, "sandbox")?;
            let app = s(args, "app")?;
            let (router, _) = hub.sandboxes.open_for(sandbox, who).map_err(|e| e.0)?;
            let path = args.get("path").and_then(Value::as_str).unwrap_or("/");
            let path = if path.starts_with('/') {
                path.to_string()
            } else {
                format!("/{path}")
            };
            let (scheme, host) = hub
                .origin()
                .split_once("://")
                .unwrap_or(("http", hub.origin()));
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
            let _ = scheme;
            Ok(json!({
                "status": status,
                "content_type": content_type,
                "content": String::from_utf8_lossy(&bytes),
                "url": signed_preview(hub, who, sandbox, app, &path)
                    .unwrap_or_else(|_| format!("{}/", hub.origin())),
            }))
        }
        "propose_app" | "propose_changes" => {
            let mut body = if name == "propose_app" {
                bundle_body(args)?
            } else {
                json!({"changes": args.get("changes").cloned().unwrap_or(Value::Null)})
            };
            body["kind"] = if name == "propose_app" {
                "app_install"
            } else {
                "record_changes"
            }
            .into();
            body["title"] = s(args, "title")?.into();
            body["summary"] = args.get("summary").cloned().unwrap_or_else(|| "".into());
            crate::proposals::propose(hub, who, &body).map_err(|e| e.0)
        }
        "sandbox_open_share" => {
            let sandbox = s(args, "sandbox")?;
            let share = s(args, "share")?;
            let sid = share.strip_prefix("shares/").unwrap_or(share);
            let person = s(args, "person")?;
            let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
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
        }
        "get_proposal" => {
            let id = s(args, "id")?;
            let id = id.strip_prefix("proposals/").unwrap_or(id);
            let p = hub.store.proposal(id)?;
            if !who.is_admin() && p.proposer != who.path() {
                return Err(Error::NotFound(format!("proposals/{id} not found")));
            }
            serde_json::to_value(p).map_err(|e| Error::Internal(e.to_string()))
        }
        other => {
            let _ = Access::Read;
            Err(Error::NotFound(format!("no tool named {other}")))
        }
    }
}

/// A preview link that signs the page in as the sandbox's admin, so it
/// works in a browser straight away.
fn signed_preview(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
) -> Result<String> {
    let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
    let token = child.store.issue_page_token(app, "people/sandbox-admin")?;
    Ok(format!(
        "{}{path}#homestead_token={}",
        child.app_origin(app),
        token.token
    ))
}

fn example_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = crate::examples::EXAMPLES
        .iter()
        .map(|(app, _, _)| *app)
        .collect();
    names.dedup();
    names
}

/// The guide, the reference and every example file, for clients that read
/// MCP resources (Claude Code lets people @-mention them).
fn resources() -> Vec<Value> {
    let mut out = vec![
        json!({"uri": "homestead://docs/guide", "name": "Building guide", "mimeType": "text/markdown",
               "description": "How to build a Homestead app: the loop, rules, patterns and a checklist"}),
        json!({"uri": "homestead://docs/reference", "name": "App reference", "mimeType": "text/markdown",
               "description": "Manifest, handlers, page SDK, sharing and the API"}),
    ];
    for (app, path, _) in crate::examples::EXAMPLES {
        out.push(json!({"uri": format!("homestead://examples/{app}/{path}"), "name": format!("{app}/{path}"),
                        "mimeType": mime_for(path)}));
    }
    out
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

fn read_resource(uri: &str) -> Option<(&'static str, &'static str)> {
    match uri {
        "homestead://docs/guide" => Some(("text/markdown", GUIDE)),
        "homestead://docs/reference" => Some(("text/markdown", DOCS)),
        _ => {
            let rest = uri.strip_prefix("homestead://examples/")?;
            let (app, path) = rest.split_once('/')?;
            crate::examples::EXAMPLES
                .iter()
                .find(|(a, p, _)| *a == app && *p == path)
                .map(|(_, p, text)| (mime_for(p), *text))
        }
    }
}

/// Prompts clients can offer as commands (in Claude Code,
/// `/mcp__homestead__build_app`).
fn prompts() -> Value {
    json!([
        {"name": "build_app", "title": "Build a Homestead app",
         "description": "Build a new app for this Homestead, in a sandbox, and propose it",
         "arguments": [{"name": "idea", "description": "What the family wants, in their words", "required": true}]},
        {"name": "change_app", "title": "Change a Homestead app",
         "description": "Change an installed app and propose the new version",
         "arguments": [
            {"name": "app", "description": "The app's id", "required": true},
            {"name": "change", "description": "What should be different", "required": true}]},
    ])
}

fn prompt(name: &str, args: &Value) -> Option<Value> {
    let arg = |k: &str| {
        args.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let text = match name {
        "build_app" => format!(
            "Build this for our Homestead: {}\n\nFollow the building guide (read_docs) step by step: look at describe_homestead, start from the closest example, build and test in a sandbox (as a member and a guest too), fix every steward warning, show me the preview link and the permission list in plain words, then propose it.",
            arg("idea")
        ),
        "change_app" => format!(
            "Change the installed app \"{}\": {}\n\nFollow the building guide (read_docs): start from its current version in describe_homestead, raise the version, test the change in a sandbox, show me the preview and anything new it would be allowed to do, then propose the upgrade.",
            arg("app"),
            arg("change")
        ),
        _ => return None,
    };
    Some(json!({
        "description": prompts().as_array()?.iter().find(|p| p["name"] == name)?["description"],
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

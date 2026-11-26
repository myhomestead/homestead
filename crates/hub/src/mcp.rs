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

pub(crate) const INSTRUCTIONS: &str = "This is a Homestead: a private household data server and personal backend kept at home. \
Homestead has only `people` and `blobs` built in — apps declare their own schemas (`collections`) and \
mesh together with declarative bindings (`list_schemas`, `suggest_bindings`, `propose_binding`) \
or reactive Bridge apps (`triggers` + `homestead.links`). \
You can act in two modes depending on the permissions granted to your connection: \
(1) **Household Assistant**: use `search_records`, `list_records`, `get_record`, `read_blob`, and `list_links` \
to answer questions from the household's real records; use `create_record` / `update_record` on collections \
where direct write was granted, or `propose_changes` when changes require admin approval. \
(2) **App & Source Builder**: check `list_agent_tasks` first when asked to help with a queued household request, \
schema overlap, or breaking schema migration (`claim_agent_task` → build/propose → `complete_agent_task`). \
Before building, call `read_docs`, `describe_homestead`, and `list_schemas`; start from the closest `get_example` \
(or inspect existing/community apps with `get_app_files`, `list_registry_apps`, and `get_registry_app_files`). \
The build loop: `create_sandbox`, `sandbox_install`, iterate with `sandbox_patch_files`, prove it works with \
`sandbox_run_handler`, `sandbox_call`, `sandbox_preview`, `sandbox_open_share`, and `sandbox_test_proposal`, \
`validate_app` until the steward has no warnings, show the preview link and permissions, then `propose_app` \
(or `propose_binding` / `propose`) and `get_proposal`. Ask for the fewest permissions that work, and never \
install apps for real yourself.";

pub(crate) fn tools() -> Value {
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
    let mut list = json!([
        {"name": "read_docs",
         "description": "Read this first. topic \"guide\" (default): how to build a Homestead app, the rules that get proposals approved, common patterns and a checklist. topic \"reference\": the full manifest, handler, page SDK, sharing and API reference.",
         "inputSchema": {"type": "object", "properties": {
            "topic": {"type": "string", "enum": ["guide", "reference"]}}}},
        {"name": "get_example",
         "description": "A complete, working example app or built-in source plugin to start from: documents, grocery-list, people, receipt-tagger, receipts, recipes, source:folder-watcher, source:gmail, or source:quick-drop. Without a name, lists them.",
         "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string", "enum": ["documents", "grocery-list", "people", "receipt-tagger", "receipts", "recipes", "source:folder-watcher", "source:gmail", "source:quick-drop"]}}}},
        {"name": "describe_homestead",
         "description": "This Homestead's registered collections (people plus app-defined schemas), active bindings, and installed apps with their permissions, extension namespaces, handlers and surfaces.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_schemas",
         "description": "List all registered household collections, all saved app_schemas, and all active app-to-collection bindings.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "suggest_bindings",
         "description": "Suggest candidate field_map bindings between an app's declared schema (or an existing household collection) and overlapping household collections.",
         "inputSchema": {"type": "object", "properties": {
            "app_id": {"type": "string", "description": "App id whose declared collections should be checked for overlaps."},
            "source_collection": {"type": "string", "description": "Collection name to match against other household collections (standalone or narrowed within app_id)."},
            "target_collection": {"type": "string", "description": "Optional target household collection to evaluate against."}}}},
        {"name": "propose_binding",
         "description": "Propose creating or updating an app collection binding (upsert_binding Proposal) with a dry-run projection preview of existing records for an admin to approve.",
         "inputSchema": {"type": "object", "properties": {
            "title": {"type": "string", "description": "Short proposal title (auto-generated if omitted)."},
            "summary": {"type": "string", "description": "Plain-language explanation of the mapping for the admin."},
            "binding": {"type": "object", "description": "NewBinding object ({app_id, app_collection, schema_version?, target_collection, filter?, defaults?, field_map?}). Flat top-level fields are also accepted."},
            "app_id": {"type": "string"},
            "app_collection": {"type": "string"},
            "schema_version": {"type": "integer"},
            "target_collection": {"type": "string"},
            "filter": {"type": "string"},
            "defaults": {"type": "object"},
            "field_map": {"type": "object", "additionalProperties": {"type": "string"}}}}},
        {"name": "search_records",
         "description": "Full-text search (FTS5) across all household collections you have permission to read. Returns matching paths, titles, snippets, and update times.",
         "inputSchema": {"type": "object", "required": ["query"], "properties": {
            "query": {"type": "string", "description": "Search keywords or phrase"},
            "collection": {"type": "string", "description": "Optional single collection (or comma-separated list) to narrow search"},
            "limit": {"type": "integer", "description": "Maximum results to return (default 25, max 100)"}}}},
        {"name": "get_record",
         "description": "Fetch a single household record by path (e.g. recipes/rc123) along with its cross-collection links.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Record path, e.g. recipes/rc123"}}}},
        {"name": "read_blob",
         "description": "Read a file blob (requires blobs:read). Returns UTF-8 text for text/JSON/markdown files, bounded base64 data for images, or metadata for binary files.",
         "inputSchema": {"type": "object", "required": ["blob"], "properties": {
            "blob": {"type": "string", "description": "Blob id or path, e.g. blobs/bl123"},
            "max_chars": {"type": "integer", "description": "Max text characters to return (default 16000, max 64000)"}}}},
        {"name": "list_links",
         "description": "List typed cross-collection links touching a record path (filtered to records you may read).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Record path, e.g. documents/dc123"},
            "rel": {"type": "string", "description": "Optional relationship name filter"},
            "direction": {"type": "string", "enum": ["both", "from", "to"]}}}},
        {"name": "create_record",
         "description": "Create a real household record directly in a collection where you have direct write permission (all writes are audited with 1-click Undo). If you only have propose permission, use propose_changes instead.",
         "inputSchema": {"type": "object", "required": ["collection", "body"], "properties": {
            "collection": {"type": "string"},
            "id": {"type": "string", "description": "Optional lowercase record id"},
            "body": {"type": "object", "description": "Record fields matching the collection schema"}}}},
        {"name": "update_record",
         "description": "Update a real household record via JSON Merge Patch in a collection where you have direct write permission.",
         "inputSchema": {"type": "object", "required": ["path", "patch"], "properties": {
            "path": {"type": "string", "description": "Record path, e.g. grocery_items/gr123"},
            "patch": {"type": "object", "description": "Fields to merge or null to clear"},
            "if_match": {"type": "string", "description": "Optional ETag for optimistic concurrency"}}}},
        {"name": "list_records",
         "description": "List real records in a collection you have permission to read (supports CEL filter and order_by).",
         "inputSchema": {"type": "object", "required": ["collection"], "properties": {
            "collection": {"type": "string"}, "filter": {"type": "string", "description": "CEL filter expression, e.g. title == \"Milk\""},
            "order_by": {"type": "string"}, "max_page_size": {"type": "integer"}}}}
    ]);
    let builder_tools = json!([
        {"name": "validate_app",
         "description": "Check a bundle against the real Homestead without changing anything. Returns the plain-language permission list, collection impact, and steward notes an admin would see.",
         "inputSchema": {"type": "object", "required": ["files"], "properties": {"files": files, "binary_files": binary}}},
        {"name": "create_sandbox",
         "description": "Make a throwaway Homestead with sample data for people and registered collections. Returns its id. Lasts 2 hours after last use.",
         "inputSchema": {"type": "object", "properties": {
            "copy_apps": {"type": "boolean", "description": "Install the real Homestead's apps (code only). Default true."},
            "sample_data": {"type": "boolean", "description": "Default true."},
            "ai_mode": {"type": "string", "enum": ["stub", "live"], "description": "AI mode inside the sandbox: \"stub\" (default, offline deterministic) or \"live\" (capped at 5 calls)."}}}},
        {"name": "get_app_files",
         "description": "Read an installed app's manifest and bundle files (UTF-8 text files and base64 binary files). Pass sandbox to read an app from a sandbox instead of the real Homestead.",
         "inputSchema": {"type": "object", "required": ["app"], "properties": {
            "app": {"type": "string", "description": "App id (e.g. grocery-list or apps/grocery-list)."},
            "sandbox": {"type": "string", "description": "Optional sandbox id to read the app bundle from instead of the real Homestead."}}}},
        {"name": "list_registry_apps",
         "description": "List apps available in the configured GitHub App Registries (with offline built-in fallback), including id, display_name, summary, category, collections, and version.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "get_registry_app_files",
         "description": "Download and SHA-256 verify a web app bundle from the configured GitHub App Registry (or built-in fallback) so you can inspect or remix it.",
         "inputSchema": {"type": "object", "required": ["id"], "properties": {
            "id": {"type": "string", "description": "Registry app id."}}}},
        {"name": "sandbox_install",
         "description": "Install or upgrade an app in a sandbox. Bump the version for each new install.",
         "inputSchema": {"type": "object", "required": ["sandbox", "files"], "properties": {
            "sandbox": {"type": "string"}, "files": files, "binary_files": binary}}},
        {"name": "sandbox_patch_files",
         "description": "Incrementally update or delete specific files of an app already installed in a sandbox, auto-bumping the patch version in manifest.json when needed, and reinstall it.",
         "inputSchema": {"type": "object", "required": ["sandbox", "app"], "properties": {
            "sandbox": {"type": "string"},
            "app": {"type": "string", "description": "Installed app id inside the sandbox."},
            "files": {"type": "object", "description": "Text files to add or replace by path.", "additionalProperties": {"type": "string"}},
            "binary_files": binary,
            "delete": {"type": "array", "items": {"type": "string"}, "description": "File paths to remove from the bundle."},
            "bump_version": {"type": "boolean", "description": "Automatically bump the semver patch version in manifest.json if not already raised (default true)."}}}},
        {"name": "sandbox_run_handler",
         "description": "Run one of an installed app's handlers in a sandbox and get its result, logs or error.",
         "inputSchema": {"type": "object", "required": ["sandbox", "app", "handler"], "properties": {
            "sandbox": {"type": "string"}, "app": {"type": "string"}, "handler": {"type": "string"},
            "input": {"description": "Passed as event.input."}}}},
        {"name": "sandbox_call",
         "description": "Call the sandbox's HTTP API as its admin, e.g. GET types, GET people, GET apps/{id}/runs, GET shares.",
         "inputSchema": {"type": "object", "required": ["sandbox", "method", "path"], "properties": {
            "sandbox": {"type": "string"}, "method": {"type": "string", "enum": ["GET", "POST", "PATCH", "DELETE"]},
            "path": {"type": "string", "description": "After /v1/, e.g. types or people?order_by=display_name"},
            "body": {},
            "as": {"type": "string", "description": "Act as one of the sandbox's people, e.g. people/sam (a member) or people/june (a guest). Default: the sandbox admin."},
            "headers": {"type": "object", "description": "Extra headers, such as If-Match or X-Homestead-Schema-Version", "additionalProperties": {"type": "string"}}}}},
        {"name": "sandbox_open_share",
         "description": "A link that opens a shared page in the sandbox as a guest would see it, signed in as that guest.",
         "inputSchema": {"type": "object", "required": ["sandbox", "share", "person"], "properties": {
            "sandbox": {"type": "string"}, "share": {"type": "string", "description": "shares/<id>"},
            "person": {"type": "string", "description": "A person it's shared with, e.g. people/june"}}}},
        {"name": "sandbox_preview",
         "description": "Fetch one of an app's pages from the sandbox (raw, no JavaScript run), plus a link that opens it in a browser already signed in, with the page's API calls going to the sandbox.",
         "inputSchema": {"type": "object", "required": ["sandbox", "app"], "properties": {
            "sandbox": {"type": "string"}, "app": {"type": "string"}, "path": {"type": "string", "description": "Default: the entry page."},
            "as": {"type": "string", "description": "Optional sandbox person for the signed preview link, e.g. people/sandbox-admin (default), people/sam (member), or people/june (guest)."}}}},
        {"name": "sandbox_test_proposal",
         "description": "Dry-run (and optionally apply) a unified ops-based Proposal inside a sandbox to verify alter_collection schemas, declarative lenses, additive JS compute() scripts, blast radius, and bindings before proposing on the real Homestead.",
         "inputSchema": {"type": "object", "required": ["sandbox", "ops"], "properties": {
            "sandbox": {"type": "string"},
            "ops": {"type": "array", "items": {"type": "object"}, "description": "Ordered ProposalOp entries (alter_collection, mutate_record, upsert_binding, sync_app_schema, install_app)."},
            "apply": {"type": "boolean", "description": "If true, also apply the proposal inside the sandbox so subsequent sandbox_call queries see the evolved state. Default: false (SAVEPOINT dry-run only)."}}}},
        {"name": "propose",
         "description": "Submit a unified ops-based Proposal (combining alter_collection with declarative lenses or additive JS transforms, upsert_binding, mutate_record, sync_app_schema, and/or install_app) on the real Homestead for admin approval.",
         "inputSchema": {"type": "object", "required": ["title", "ops"], "properties": {
            "title": {"type": "string"},
            "summary": {"type": "string", "description": "What it changes and why, for the admin."},
            "ops": {"type": "array", "items": {"type": "object"}}}}},
        {"name": "propose_app",
         "description": "Propose installing or upgrading the app on the real Homestead. An admin reviews and approves it.",
         "inputSchema": {"type": "object", "required": ["title", "files"], "properties": {
            "title": {"type": "string"}, "summary": {"type": "string", "description": "What it does and why, for the admin."},
            "files": files, "binary_files": binary,
            "sandbox_preview_url": {"type": "string", "description": "Optional sandbox preview URL from sandbox_preview so the admin can try the app live while reviewing the proposal."}}}},
        {"name": "propose_changes",
         "description": "Propose record changes on the real Homestead: [{op: create, collection, id?, body} | {op: update, path, patch} | {op: delete, path}].",
         "inputSchema": {"type": "object", "required": ["title", "changes"], "properties": {
            "title": {"type": "string"}, "summary": {"type": "string"}, "changes": {"type": "array", "items": {"type": "object"}}}}},
        {"name": "get_proposal",
         "description": "See a proposal's state: open, applied, rejected (with the reason), failed or reverted.",
         "inputSchema": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
        {"name": "list_agent_tasks",
         "description": "List queued agent tasks waiting for an AI assistant (app build requests, app changes, remixes, schema meshing handoffs, breaking schema migrations, or custom requests) with full structured context.",
         "inputSchema": {"type": "object", "properties": {
            "state": {"type": "string", "enum": ["open", "claimed", "done", "dismissed", "all"], "description": "Filter by task state. Defaults to \"open\"."}}}},
        {"name": "claim_agent_task",
         "description": "Claim an open agent task to mark it in-progress for the connected assistant.",
         "inputSchema": {"type": "object", "required": ["id"], "properties": {
            "id": {"type": "string", "description": "Agent task id (e.g. at12345678 or agent-tasks/at12345678)."}}}},
        {"name": "complete_agent_task",
         "description": "Mark an agent task done after submitting a Proposal, optionally linking the submitted proposal path.",
         "inputSchema": {"type": "object", "required": ["id"], "properties": {
            "id": {"type": "string", "description": "Agent task id (e.g. at12345678 or agent-tasks/at12345678)."},
            "proposal": {"type": "string", "description": "Optional linked proposal path (e.g. proposals/pr12345678)."}}}},
        {"name": "list_sources",
         "description": "List installed one-way Source plugins, built-in source examples, apps declaring intake handlers (and accepted kinds), and active pipelines (non-secret metadata only).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "validate_source",
         "description": "Validate a one-way Source plugin bundle (kind: \"source\") and return its capability summary and Steward static review notes without changing anything.",
         "inputSchema": {"type": "object", "required": ["files"], "properties": {
            "files": files, "binary_files": binary}}},
        {"name": "sandbox_install_source",
         "description": "Install a one-way Source plugin bundle inside a sandbox.",
         "inputSchema": {"type": "object", "required": ["sandbox", "files"], "properties": {
            "sandbox": {"type": "string"}, "files": files, "binary_files": binary}}}
    ]);
    let source_tools = json!([
        {"name": "sandbox_test_source",
         "description": "Run an installed sandbox Source plugin completely offline against mock_http fixtures or mock_files, optionally delivering emitted items to a sandbox app's intake handler end-to-end.",
         "inputSchema": {"type": "object", "required": ["sandbox", "source"], "properties": {
            "sandbox": {"type": "string"},
            "source": {"type": "string", "description": "Installed source id in the sandbox."},
            "trigger_kind": {"type": "string", "description": "schedule, watch, webhook, manual, or preview (default: manual)."},
            "config": {"type": "object", "description": "Non-secret source config values."},
            "state": {"type": "object", "description": "Optional initial sync cursor state."},
            "mock_http": {"type": "array", "items": {"type": "object"}, "description": "Offline HTTP fixtures: [{match_url, method?, status?, headers?, body_text?, body_base64?}]."},
            "mock_files": {"type": "array", "items": {"type": "object"}, "description": "Mock folder files: [{path, content_base64?, content_text?}]."},
            "webhook_request": {"type": "object", "description": "Optional synthetic webhook event.request payload."},
            "deliver_to_app": {"type": "object", "description": "Optional {app_id, intake_handler_id, defaults?} to run full Pipeline Ledger + App intake delivery inside the sandbox."}}}},
        {"name": "propose_source",
         "description": "Propose installing or upgrading a one-way Source plugin bundle on the real Homestead for admin approval.",
         "inputSchema": {"type": "object", "required": ["title", "files"], "properties": {
            "title": {"type": "string"},
            "summary": {"type": "string", "description": "What external API or folder this source reads and what items it emits."},
            "files": files, "binary_files": binary}}}
    ]);
    if let Some(items) = list.as_array_mut() {
        if let Some(extra) = builder_tools.as_array() {
            items.extend(extra.iter().cloned());
        }
        if let Some(extra) = source_tools.as_array() {
            items.extend(extra.iter().cloned());
        }
    }
    if let Some(items) = list.as_array_mut() {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let is_read_only = matches!(
                name,
                "read_docs"
                    | "get_example"
                    | "describe_homestead"
                    | "list_schemas"
                    | "suggest_bindings"
                    | "search_records"
                    | "get_record"
                    | "read_blob"
                    | "list_links"
                    | "list_records"
                    | "validate_app"
                    | "get_app_files"
                    | "list_registry_apps"
                    | "get_registry_app_files"
                    | "get_proposal"
                    | "list_agent_tasks"
                    | "list_sources"
                    | "validate_source"
            );
            item["annotations"] = if is_read_only {
                read_only.clone()
            } else {
                local_write.clone()
            };
        }
    }
    list
}

/// Canonical list of MCP tool names served by Homestead, used by local harness
/// runners to distinguish Homestead MCP tool calls from host FS/shell actions.
pub const TOOL_NAMES: &[&str] = &[
    "read_docs",
    "get_example",
    "describe_homestead",
    "list_schemas",
    "suggest_bindings",
    "propose_binding",
    "search_records",
    "get_record",
    "read_blob",
    "list_links",
    "create_record",
    "update_record",
    "list_records",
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
    "sandbox_test_proposal",
    "propose",
    "propose_app",
    "propose_changes",
    "get_proposal",
    "list_agent_tasks",
    "claim_agent_task",
    "complete_agent_task",
    "list_sources",
    "validate_source",
    "sandbox_install_source",
    "sandbox_test_source",
    "propose_source",
];

fn with_mcp_headers(mut res: Response, protocol_version: &str) -> Response {
    if let Ok(v) = header::HeaderValue::from_str(protocol_version) {
        res.headers_mut()
            .insert(header::HeaderName::from_static("mcp-protocol-version"), v);
    }
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    res
}

fn rpc_ok(id: Value, result: Value) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
}

fn rpc_err(id: Value, code: i64, message: &str) -> Response {
    Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}))
        .into_response()
}

fn requested_protocol_version(headers: &HeaderMap) -> &'static str {
    let asked = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    PROTOCOL_VERSIONS
        .iter()
        .copied()
        .find(|v| *v == asked)
        .unwrap_or(PROTOCOL_VERSIONS[0])
}

/// `GET /mcp`: Unauthenticated callers receive the RFC 9728 OAuth challenge;
/// authenticated callers receive `405 Method Not Allowed` per MCP Streamable
/// HTTP §2.1 because this server responds with JSON on `POST /mcp` rather than
/// server-initiated SSE streams.
pub async fn handle_get(State(hub): State<AppState>, headers: HeaderMap) -> Response {
    match require(&hub, &headers) {
        Ok(_) => {
            let mut res = (StatusCode::METHOD_NOT_ALLOWED, "use POST /mcp").into_response();
            res.headers_mut()
                .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
            with_mcp_headers(res, requested_protocol_version(&headers))
        }
        Err(e) if e.0.is_unauthenticated() => crate::oauth::challenge(&hub, &headers, e),
        Err(e) => e.into_response(),
    }
}

/// `DELETE /mcp`: Stateless Streamable HTTP server has no server-side session
/// to terminate.
pub async fn handle_delete(headers: HeaderMap) -> Response {
    let mut res = (StatusCode::METHOD_NOT_ALLOWED, "stateless MCP endpoint").into_response();
    res.headers_mut()
        .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
    with_mcp_headers(res, requested_protocol_version(&headers))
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
    let mut proto = requested_protocol_version(&headers);
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return with_mcp_headers(rpc_err(Value::Null, -32700, "parse error"), proto);
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));
    let Some(id) = id else {
        // A notification, such as notifications/initialized.
        return with_mcp_headers(StatusCode::ACCEPTED.into_response(), proto);
    };
    let res = match method {
        "initialize" => {
            let asked = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("");
            let version = PROTOCOL_VERSIONS
                .iter()
                .copied()
                .find(|v| *v == asked)
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            proto = version;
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
    };
    with_mcp_headers(res, proto)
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

pub(crate) async fn call_tool(hub: &Arc<Hub>, who: &Principal, name: &str, args: &Value) -> Result<Value> {
    match name {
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
                "source_examples": ["source:folder-watcher", "source:gmail", "source:quick-drop"],
            })),
            Some(name) => {
                if let Some(src_id) = name.strip_prefix("source:") {
                    let files: serde_json::Map<String, Value> = crate::examples::BUILTIN_SOURCES
                        .iter()
                        .filter(|(id, _, _)| *id == src_id)
                        .map(|(_, path, text)| (path.to_string(), Value::String(text.to_string())))
                        .collect();
                    if files.is_empty() {
                        return Err(Error::NotFound(format!("no source example called {name}")));
                    }
                    return Ok(json!({
                        "name": name,
                        "files": files,
                        "note": "Change the id, display_name, and capabilities.network.allow before proposing your own source plugin."
                    }));
                }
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
            let bindings = if has_schema_read {
                hub.store.bindings(None, None)?
            } else {
                Vec::new()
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
                "apps_dir": hub.store.apps_dir().to_string_lossy(),
                "collections": collections,
                "core_types": collections,
                "permissions": permissions,
                "can_read_blobs": who.can(Access::Read, "blobs"),
                "can_build": has_schema_read,
                "core_types": collections,
                "permissions": permissions,
                "can_read_blobs": who.can(Access::Read, "blobs"),
                "can_build": has_schema_read,
                "bindings": bindings,
                "service_scopes": homestead_core::auth::SERVICE_SCOPES,
                "installed_apps": apps,
                "you": who.path(),
            }))
        }
        "list_schemas" => {
            require_scope(who, "schema:read")?;
            Ok(json!({
                "collections": hub.store.collections()?,
                "app_schemas": hub.store.all_app_schemas()?,
                "bindings": hub.store.bindings(None, None)?,
            }))
        }
        "suggest_bindings" => {
            require_scope(who, "schema:read")?;
            let app_id = args
                .get("app_id")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let source_collection = args
                .get("source_collection")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let target_collection = args
                .get("target_collection")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());

            let suggestions = match (app_id, source_collection) {
                (Some(aid), src_opt) => {
                    let declared_all = if let Some(schema) = hub.store.app_schema(aid, None)? {
                        schema.collections
                    } else if let Some(manifest) = hub.store.manifest(aid)? {
                        manifest.collections
                    } else {
                        return Err(Error::NotFound(format!("no schema found for apps/{aid}")));
                    };
                    let declared = match src_opt {
                        Some(src) => {
                            let found: Vec<_> = declared_all
                                .into_iter()
                                .filter(|c| c.name == src)
                                .collect();
                            if !found.is_empty() {
                                found
                            } else {
                                vec![hub.store.collection(src)?]
                            }
                        }
                        None => declared_all,
                    };
                    let own_targets: Vec<String> = if target_collection.is_none() {
                        hub.store
                            .active_bindings_for_app(aid, None)?
                            .into_iter()
                            .map(|b| b.target_collection)
                            .collect()
                    } else {
                        Vec::new()
                    };
                    let exclude: Vec<&str> = own_targets.iter().map(String::as_str).collect();
                    homestead_core::bindings::suggest_overlaps_for_collections(
                        &hub.store,
                        aid,
                        &declared,
                        &exclude,
                        target_collection,
                    )?
                }
                (None, Some(src)) => {
                    let coll = hub.store.collection(src)?;
                    homestead_core::bindings::suggest_overlaps_for_collections(
                        &hub.store,
                        src,
                        &[coll],
                        &[src],
                        target_collection,
                    )?
                }
                (None, None) => {
                    return Err(Error::invalid("provide app_id or source_collection"));
                }
            };
            Ok(json!({"suggestions": suggestions}))
        }
        "propose_binding" => {
            let mut body = args
                .as_object()
                .cloned()
                .ok_or_else(|| Error::invalid("arguments must be a JSON object"))?;
            body.insert("kind".into(), "upsert_binding".into());
            let has_title = body
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.trim().is_empty());
            if !has_title {
                let src = body
                    .get("binding")
                    .and_then(Value::as_object)
                    .unwrap_or(&body);
                let app_id = src.get("app_id").and_then(Value::as_str).unwrap_or("app");
                let app_coll = src
                    .get("app_collection")
                    .and_then(Value::as_str)
                    .unwrap_or("collection");
                let target_coll = src
                    .get("target_collection")
                    .and_then(Value::as_str)
                    .unwrap_or("target");
                body.insert(
                    "title".into(),
                    format!("Bind {app_id} {app_coll} to {target_coll}").into(),
                );
            }
            if !body.contains_key("summary") {
                body.insert("summary".into(), "".into());
            }
            crate::proposals::propose(hub, who, &Value::Object(body)).map_err(|e| e.0)
        }
        "search_records" => {
            let query = s(args, "query")?;
            let collections: Option<Vec<String>> = args
                .get("collection")
                .and_then(Value::as_str)
                .map(|raw| {
                    raw.split(',')
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty());
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(homestead_core::search::DEFAULT_SEARCH_LIMIT);
            let hits = hub
                .store
                .search(who, query, collections.as_deref(), limit)?;
            Ok(json!({ "results": hits }))
        }
        "get_record" => {
            let path = s(args, "path")?;
            let (collection, id) = ops::split_path(path)?;
            let res = ops::visible(hub, who, collection, id, Access::Read)?;
            let links = ops::link_list_with_version(hub, who, path, None, Some("both"), None)
                .unwrap_or_else(|_| json!([]));
            Ok(json!({
                "record": res.to_json(),
                "links": links,
            }))
        }
        "read_blob" => {
            who.check(Access::Read, "blobs", None)?;
            let raw = s(args, "blob")?;
            let id = raw.strip_prefix("blobs/").unwrap_or(raw);
            let (meta, bytes) = hub.store.read_blob(id)?;
            if !who.can_see_owner(&meta.owner) {
                return Err(Error::NotFound(format!("blobs/{id} not found")));
            }
            let max_chars = args
                .get("max_chars")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(256, 64_000))
                .unwrap_or(16_000);
            let ct = meta.content_type.to_ascii_lowercase();
            let is_text = ct.starts_with("text/")
                || ct == "application/json"
                || ct == "application/xml"
                || ct == "application/csv";
            let is_image = ct.starts_with("image/");
            if is_text {
                let text_full = String::from_utf8_lossy(&bytes);
                let truncated = text_full.chars().count() > max_chars;
                let text: String = text_full.chars().take(max_chars).collect();
                Ok(json!({
                    "blob": meta,
                    "encoding": "utf-8",
                    "text": text,
                    "truncated": truncated,
                }))
            } else if is_image && bytes.len() <= 2 * 1024 * 1024 {
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                Ok(json!({
                    "blob": meta,
                    "encoding": "base64",
                    "data_base64": b64,
                }))
            } else {
                Ok(json!({
                    "blob": meta,
                    "encoding": "binary",
                    "note": "Binary or oversized file; check linked record fields (e.g. summary, extracted fields) for text content.",
                }))
            }
        }
        "list_links" => {
            let path = s(args, "path")?;
            let rel = args
                .get("rel")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let direction = args
                .get("direction")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let links = ops::link_list_with_version(hub, who, path, rel, direction, None)?;
            Ok(json!({ "results": links }))
        }
        "create_record" => {
            let collection = s(args, "collection")?;
            if !who.can(Access::Write, collection) {
                return Err(Error::PermissionDenied(format!(
                    "direct write is not enabled for \"{collection}\"; use `propose_changes` to submit a change for admin approval"
                )));
            }
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let body = args
                .get("body")
                .cloned()
                .filter(Value::is_object)
                .ok_or_else(|| Error::invalid("body must be a JSON object"))?;
            let res = ops::create(hub, who, collection, id, body)?;
            Ok(res.to_json())
        }
        "update_record" => {
            let path = s(args, "path")?;
            let (collection, id) = ops::split_path(path)?;
            if !who.can(Access::Write, collection) {
                return Err(Error::PermissionDenied(format!(
                    "direct write is not enabled for \"{collection}\"; use `propose_changes` to submit a change for admin approval"
                )));
            }
            let patch = args
                .get("patch")
                .cloned()
                .filter(Value::is_object)
                .ok_or_else(|| Error::invalid("patch must be a JSON object"))?;
            let if_match = args
                .get("if_match")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let res = ops::update(hub, who, collection, id, patch, if_match)?;
            Ok(res.to_json())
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
            let ai_mode = match args.get("ai_mode") {
                None | Some(Value::Null) => "stub",
                Some(v) => v
                    .as_str()
                    .ok_or_else(|| Error::invalid("ai_mode must be \"stub\" or \"live\""))?,
            };
            let mut out = sandboxes::make(hub, who, copy, sample, ai_mode).map_err(|e| e.0)?;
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
        "get_app_files" => {
            require_scope(who, "schema:read")?;
            let raw_app = s(args, "app")?;
            let app_id = raw_app.strip_prefix("apps/").unwrap_or(raw_app).trim();
            let (files, manifest) = if let Some(sb) = args
                .get("sandbox")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                let child = hub.sandboxes.hub_for(sb, who).map_err(|e| e.0)?;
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
        }
        "list_registry_apps" => {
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
        "get_registry_app_files" => {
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
        "sandbox_patch_files" => {
            let sandbox = s(args, "sandbox")?;
            let raw_app = s(args, "app")?;
            let app_id = raw_app.strip_prefix("apps/").unwrap_or(raw_app).trim();
            let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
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
                    let text = v
                        .as_str()
                        .ok_or_else(|| Error::invalid(format!("files.{k} must be a string")))?;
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
                    if let Ok(mut manifest_json) = serde_json::from_slice::<Value>(manifest_bytes) {
                        let new_ver = manifest_json
                            .get("version")
                            .and_then(Value::as_str)
                            .unwrap_or(&old_version);
                        if homestead_core::app::version_key(new_ver)
                            <= homestead_core::app::version_key(&old_version)
                        {
                            manifest_json["version"] = json!(bump_semver_patch(&old_version));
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
            if let Ok(url) = signed_preview_as(hub, who, sandbox, &installed_id, "/", None) {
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
            let as_person = args.get("as").and_then(Value::as_str);
            let (router, _) = hub.sandboxes.open_for(sandbox, who).map_err(|e| e.0)?;
            let path = args.get("path").and_then(Value::as_str).unwrap_or("/");
            let path = if path.starts_with('/') {
                path.to_string()
            } else {
                format!("/{path}")
            };
            let origin = hub.origin();
            let (scheme, host) = origin.split_once("://").unwrap_or(("http", origin.as_str()));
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
                "url": signed_preview_as(hub, who, sandbox, app, &path, as_person)
                    .unwrap_or_else(|_| format!("{}/", hub.origin())),
            }))
        }
        "sandbox_test_proposal" => {
            let sandbox = s(args, "sandbox")?;
            let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
            let admin = Principal::Person {
                id: "sandbox-admin".into(),
                role: homestead_core::Role::Admin,
            };
            let (_, ops_list) = homestead_core::proposal::normalize_proposal_ops(args)?;
            let op_previews =
                crate::proposals::preview_ops(&child, &admin, &ops_list).map_err(|e| e.0)?;
            let apply = args.get("apply").and_then(Value::as_bool).unwrap_or(false);
            if apply {
                let body = json!({
                    "title": "Sandbox test proposal",
                    "summary": "Applied via sandbox_test_proposal",
                    "ops": ops_list,
                });
                let created = crate::proposals::propose(&child, &admin, &body).map_err(|e| e.0)?;
                let pid = created["id"].as_str().unwrap_or_default().to_string();
                let payload = child.store.proposal_payload(&pid)?;
                let applied = crate::proposals::apply_ops_for_test(&child, &admin, &pid, &payload)?;
                let _ = child.store.decide_proposal(
                    &pid,
                    &["open"],
                    "applied",
                    &admin.path(),
                    Some(&applied),
                    None,
                );
                Ok(json!({
                    "applied": true,
                    "proposal": format!("proposals/{pid}"),
                    "ops": op_previews,
                }))
            } else {
                Ok(json!({
                    "applied": false,
                    "ops": op_previews,
                }))
            }
        }
        "propose" => {
            let body = json!({
                "title": s(args, "title")?,
                "summary": args.get("summary").cloned().unwrap_or_else(|| "".into()),
                "ops": args.get("ops").cloned().unwrap_or(Value::Null),
            });
            crate::proposals::propose(hub, who, &body).map_err(|e| e.0)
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
            if name == "propose_app" {
                if let Some(u) = args.get("sandbox_preview_url").and_then(Value::as_str) {
                    body["sandbox_preview_url"] = json!(u);
                }
            }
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
            serde_json::to_value(crate::proposals::view_proposal(hub, who, p))
                .map_err(|e| Error::Internal(e.to_string()))
        }
        "list_agent_tasks" => {
            require_scope(who, "proposals:write")?;
            let state = match args.get("state").and_then(Value::as_str).map(str::trim) {
                None | Some("") => Some("open"),
                Some("all") => None,
                Some(other) => Some(other),
            };
            let tasks = hub.store.agent_tasks(state)?;
            Ok(json!({
                "agent_tasks": tasks,
                "results": tasks,
            }))
        }
        "claim_agent_task" => {
            require_scope(who, "proposals:write")?;
            let id = s(args, "id")?;
            let task = hub.store.claim_agent_task(id, &who.path())?;
            hub.store
                .log_auth(&who.path(), "agent_task.claim", &task.path)?;
            serde_json::to_value(task).map_err(|e| Error::Internal(e.to_string()))
        }
        "complete_agent_task" => {
            require_scope(who, "proposals:write")?;
            let id = s(args, "id")?;
            let proposal = args.get("proposal").and_then(Value::as_str);
            let task = hub.store.complete_agent_task(id, proposal, &who.path())?;
            hub.store
                .log_auth(&who.path(), "agent_task.complete", &task.path)?;
            serde_json::to_value(task).map_err(|e| Error::Internal(e.to_string()))
        }
        "list_sources" => {
            require_scope(who, "schema:read")?;
            let sources = hub.store.list_sources()?;
            let pipelines: Vec<Value> = hub
                .store
                .list_pipelines()?
                .into_iter()
                .map(|p| {
                    json!({
                        "id": p.id,
                        "display_name": p.display_name,
                        "source_id": p.source_id,
                        "target_app_id": p.target_app_id,
                        "intake_handler_id": p.intake_handler_id,
                        "enabled": p.enabled,
                        "last_run_status": p.last_run_status,
                    })
                })
                .collect();
            let mut intake_targets = Vec::new();
            for m in hub.store.installed_manifests()? {
                for h in &m.handlers {
                    if let Some(intake) = &h.intake {
                        intake_targets.push(json!({
                            "app_id": m.id,
                            "app_display_name": m.display_name,
                            "handler_id": h.id,
                            "accepts": intake.accepts,
                        }));
                    }
                }
            }
            Ok(json!({
                "sources": sources,
                "builtin_examples": crate::examples::list_source_examples(),
                "intake_targets": intake_targets,
                "pipelines": pipelines,
            }))
        }
        "validate_source" => {
            require_scope(who, "schema:read")?;
            let decoded = homestead_core::app::decode_files(&bundle_body(args)?)?;
            let preview = hub.store.preview_source_install(&decoded)?;
            serde_json::to_value(preview).map_err(|e| Error::Internal(e.to_string()))
        }
        "sandbox_install_source" => {
            require_scope(who, "sandboxes:write")?;
            let sb = s(args, "sandbox")?;
            let child = hub.sandboxes.hub_for(sb, who).map_err(|e| e.0)?;
            let decoded = homestead_core::app::decode_files(&bundle_body(args)?)?;
            let installed = child.store.install_source(&decoded, &who.path())?;
            serde_json::to_value(installed).map_err(|e| Error::Internal(e.to_string()))
        }
        "sandbox_test_source" => {
            require_scope(who, "sandboxes:write")?;
            let sb = s(args, "sandbox")?;
            let src_id = s(args, "source")?;
            let child = hub.sandboxes.hub_for(sb, who).map_err(|e| e.0)?;
            let src = child.store.source(src_id)?;
            let trigger_kind = args
                .get("trigger_kind")
                .and_then(Value::as_str)
                .unwrap_or("manual");
            let trigger = src
                .manifest
                .triggers
                .iter()
                .find(|t| t.kind_name() == trigger_kind)
                .or_else(|| src.manifest.triggers.first())
                .ok_or_else(|| Error::FailedPrecondition("source has no triggers".into()))?;
            let script = String::from_utf8(child.store.source_file(&src.id, trigger.handler_file())?)
                .map_err(|_| Error::invalid("source handler is not UTF-8"))?;

            let mock_http: Vec<crate::source_runtime::MockHttpFixture> = match args.get("mock_http") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone())
                    .map_err(|e| Error::invalid(format!("invalid mock_http fixtures: {e}")))?,
                _ => Vec::new(),
            };

            // Populate isolated temp dir when mock_files is supplied
            let mut temp_folder: Option<std::path::PathBuf> = None;
            if let Some(arr) = args.get("mock_files").and_then(Value::as_array) {
                let dir = std::env::temp_dir().join(format!(
                    "hs-sb-src-{}",
                    homestead_core::ids::random(10)
                ));
                std::fs::create_dir_all(&dir).map_err(|e| Error::Internal(e.to_string()))?;
                for entry in arr {
                    let rel = entry
                        .get("path")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("mock_files entry requires path"))?;
                    if rel.starts_with('/') || rel.contains("..") {
                        return Err(Error::invalid("mock_files path must be relative"));
                    }
                    let dest = dir.join(rel);
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| Error::Internal(e.to_string()))?;
                    }
                    let bytes = if let Some(b64) = entry.get("content_base64").and_then(Value::as_str) {
                        base64::engine::general_purpose::STANDARD
                            .decode(b64)
                            .map_err(|e| Error::invalid(format!("invalid base64 in mock_files: {e}")))?
                    } else {
                        entry
                            .get("content_text")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .as_bytes()
                            .to_vec()
                    };
                    std::fs::write(&dest, &bytes).map_err(|e| Error::Internal(e.to_string()))?;
                }
                temp_folder = Some(dir);
            }

            let config = args.get("config").cloned().unwrap_or_else(|| json!({}));
            let init_state = args.get("state").cloned().unwrap_or_else(|| json!({}));
            let mut event = json!({
                "type": trigger_kind,
                "config": config,
            });
            if let Some(wh) = args.get("webhook_request") {
                if !wh.is_null() {
                    event["request"] = wh.clone();
                }
            }

            let opts = crate::source_runtime::SourceRunOptions {
                preview: trigger_kind == "preview",
                mock_http: Some(mock_http),
                folder_override: temp_folder.clone(),
                ephemeral_state: Some(init_state),
            };
            let child_exec = child.clone();
            let manifest_exec = src.manifest.clone();
            let script_exec = script.clone();
            let event_exec = event.clone();
            let exec = tokio::task::spawn_blocking(move || {
                crate::source_runtime::execute_source(
                    child_exec,
                    None,
                    &manifest_exec,
                    &script_exec,
                    &event_exec,
                    opts,
                )
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;

            if let Some(dir) = temp_folder {
                let _ = std::fs::remove_dir_all(dir);
            }

            let mut delivery_result = Value::Null;
            if exec.error.is_none() {
                if let Some(deliver) = args.get("deliver_to_app").and_then(Value::as_object) {
                    let app_id = deliver
                        .get("app_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| Error::invalid("deliver_to_app requires app_id"))?;
                    let handler_id = deliver
                        .get("intake_handler_id")
                        .and_then(Value::as_str)
                        .unwrap_or("intake");
                    let defaults = deliver.get("defaults").cloned().unwrap_or_else(|| json!({}));
                    let pl = child.store.create_pipeline(homestead_core::NewPipeline {
                        display_name: format!("Sandbox test {}", src.id),
                        source_id: src.id.clone(),
                        target_app_id: app_id.to_string(),
                        intake_handler_id: handler_id.to_string(),
                        config: json!({}),
                        defaults,
                        folder_path: None,
                        enabled: true,
                        schedule_override: None,
                    })?;
                    let run = child.store.start_source_run(&pl.id, "sandbox_test")?;
                    let c2 = child.clone();
                    let pl2 = pl.clone();
                    let rid = run.id.clone();
                    let items = exec.emitted.clone();
                    let dels = exec.deleted_ids.clone();
                    let logs = exec.logs.clone();
                    let done = tokio::task::spawn_blocking(move || {
                        crate::pipelines::deliver_batch(&c2, &pl2, &rid, items, dels, logs)
                    })
                    .await
                    .map_err(|e| Error::Internal(e.to_string()))??;
                    let finished = child.store.finish_source_run(&pl.id, &run.id, done)?;
                    delivery_result = serde_json::to_value(finished)
                        .map_err(|e| Error::Internal(e.to_string()))?;
                }
            }

            Ok(json!({
                "emitted_items": exec.emitted,
                "deleted_ids": exec.deleted_ids,
                "next_state": exec.next_state,
                "logs": exec.logs,
                "error": exec.error,
                "delivery": delivery_result,
            }))
        }
        "propose_source" => {
            require_scope(who, "proposals:write")?;
            let bundle = bundle_body(args)?;
            let body = json!({
                "kind": "source_install",
                "title": s(args, "title")?,
                "summary": args.get("summary").and_then(Value::as_str).unwrap_or(""),
                "files": bundle["files"],
            });
            crate::proposals::propose(hub, who, &body).map_err(|e| e.0)
        }
        other => {
            let _ = Access::Read;
            Err(Error::NotFound(format!("no tool named {other}")))
        }
    }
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

/// A preview link that signs the page in as the sandbox's admin (or a chosen
/// sandbox person), so it works in a browser straight away.
fn signed_preview(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
) -> Result<String> {
    signed_preview_as(hub, who, sandbox, app, path, None)
}

pub(crate) fn signed_preview_as(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
    person: Option<&str>,
) -> Result<String> {
    let child = hub.sandboxes.hub_for(sandbox, who).map_err(|e| e.0)?;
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

fn example_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = crate::examples::EXAMPLES
        .iter()
        .map(|(app, _, _)| *app)
        .collect();
    names.sort_unstable();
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
        {"name": "remix_app", "title": "Remix a Homestead or registry app",
         "description": "Clone an installed or registry app and customize it for your family",
         "arguments": [
            {"name": "source_app", "description": "The installed or registry app id to remix", "required": true},
            {"name": "idea", "description": "How you want to customize or reshape it", "required": true},
            {"name": "mode", "description": "Optional: \"new_app\" (default, fork with a new id) or \"keep_data\" (mesh with existing collections)", "required": false}]},
        {"name": "mesh_apps", "title": "Connect two Homestead apps",
         "description": "Mesh overlapping app schemas via declarative bindings or build a reactive Bridge handler using triggers and homestead.links",
         "arguments": [
            {"name": "goal", "description": "How the apps should work together", "required": true}]},
        {"name": "build_source", "title": "Build a one-way Source plugin",
         "description": "Build a capability-contained one-way ingestion plugin for an external API or folder, test it offline with mock fixtures in a sandbox, and propose it",
         "arguments": [
            {"name": "service", "description": "The external API, service, or folder source (e.g. Fastmail, SimpleFIN, Google Drive, school ICS calendar)", "required": true},
            {"name": "goal", "description": "What items it should import into your Homestead", "required": true}]},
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
            "Build this for our Homestead: {}\n\nFollow the building guide (read_docs) step by step: inspect describe_homestead and list_schemas (apps declare their own collections in manifest.json; only people and blobs are built in), start from the closest example or registry app (get_example / list_registry_apps), build and test in a sandbox (as a member and a guest too), fix every steward warning, show me the preview link and the permission list in plain words, then propose it with propose_app (passing sandbox_preview_url).",
            arg("idea")
        ),
        "change_app" => format!(
            "Change the installed app \"{}\": {}\n\nFirst call get_app_files for \"{}\" to inspect its actual manifest and source files, plus read_docs, describe_homestead, and list_schemas. Create a sandbox (copy_apps: true), iterate cleanly with sandbox_patch_files (which auto-bumps the patch version) and sandbox_preview, run validate_app until there are no unexpected steward warnings, show me the preview link and what changed, then propose the upgrade with propose_app (passing sandbox_preview_url).",
            arg("app"),
            arg("change"),
            arg("app")
        ),
        "remix_app" => {
            let source = arg("source_app");
            let idea = arg("idea");
            let mode = arg("mode");
            let mode_note = if mode == "keep_data" {
                "Keep the family's existing data accessible by reusing or binding to the existing collection (via propose_binding if needed)."
            } else {
                "Fork this as a separate app with a fresh lowercase id and set manifest.remixed_from to record its origin."
            };
            format!(
                "Remix the app \"{source}\": {idea}\n\n{mode_note}\n\nFirst load its source bundle with get_app_files (if installed) or get_registry_app_files (if from the registry), plus read_docs, describe_homestead, and list_schemas. Build and verify the remixed app in a sandbox (create_sandbox, sandbox_install / sandbox_patch_files, sandbox_preview as admin/member/guest), run validate_app, show me the preview link and permissions, then propose it with propose_app (passing sandbox_preview_url)."
            )
        }
        "mesh_apps" => format!(
            "Connect apps on our Homestead: {}\n\nCall list_schemas and suggest_bindings first. For 1-to-1 overlapping collections, use propose_binding (with field_map/filter/defaults) so an admin can review the projection preview and approve. For cross-domain workflows, build a small Bridge app with triggers and homestead.links in a sandbox and propose it with propose_app.",
            arg("goal")
        ),
        "build_source" => format!(
            "Build a one-way Homestead Source plugin for {}: {}\n\nCall list_sources to inspect target apps' accepted intake kinds (e.g. file, email, transaction, event) and call get_example with \"source:gmail\" or \"source:folder-watcher\" for reference. Declare manifest.json with kind: \"source\" and the narrowest possible capabilities.network.allow (never hardcode secrets—use hub-managed auth injection and homestead.net.fetchToBlob for large attachments). Test completely offline in a sandbox using create_sandbox -> sandbox_install_source -> sandbox_test_source (with mock_http / mock_files and deliver_to_app), verify zero steward warnings with validate_source, then submit via propose_source.",
            arg("service"),
            arg("goal")
        ),
        _ => return None,
    };
    Some(json!({
        "description": prompts().as_array()?.iter().find(|p| p["name"] == name)?["description"],
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

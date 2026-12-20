//! An MCP server for household assistants and app builder agents, at `/mcp`
//! (Streamable HTTP: JSON-RPC on `POST /mcp`, server-push SSE on `GET /mcp`,
//! and session teardown on `DELETE /mcp`). Agents authenticate with an OAuth
//! token scoped to the collections and builder tools (`schema:read`,
//! `sandboxes:write`) the person granted.
//!
//! The build loop: read the docs and the Homestead's shape, make a sandbox,
//! install and run an app there against sample data, preview its pages, and
//! verify it with `validate_app` before deploying with `homestead deploy` or
//! installing in the console.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(feature = "apps")]
use axum::body::{to_bytes, Body};
use axum::extract::State;
#[cfg(feature = "apps")]
use axum::http::Request;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use homestead_core::access::{app_allows_record_verb, RecordVerb};
use homestead_core::{ids, Access, Error, ListParams, Principal, Resource, Result};
use serde_json::{json, Value};
#[cfg(feature = "apps")]
use tower::ServiceExt;

use crate::auth::{raw_token, require};
#[cfg(feature = "apps")]
use crate::sandboxes;
use crate::sync::MpscEventStream;
use crate::{ops, AppState, Hub};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DOCS: &str = include_str!("../../../docs/apps.md");
const GUIDE: &str = include_str!("../../../docs/building.md");

pub(crate) const INSTRUCTIONS: &str = "This is a Homestead: a private household data server and personal backend kept at home. \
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

pub(crate) const HOMEBASE_INSTRUCTIONS: &str = "This is a Homebase: an AEP-compliant single-binary personal backend kept at home. \
Use `describe_homebase`, `list_schemas`, `search_records`, `list_records`, `get_record`, `read_blob`, and `list_links` \
to inspect and query structured collections, and `create_record`, `update_record`, or `create_schema` (admin) where write permission is granted.";

pub(crate) fn homebase_tools() -> Value {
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
        {"name": "describe_homebase",
         "description": "Describe this Homebase instance: registered collections, live OpenAPI URL, and your effective permissions.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_schemas",
         "description": "List all registered AEP collections and their field schemas.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "create_schema",
         "description": "Register a new dynamic AEP collection schema (admin only).",
         "inputSchema": {"type": "object", "required": ["name", "fields"], "properties": {
            "name": {"type": "string", "description": "Lowercase AEP-122 collection name, e.g. recipes"},
            "type_name": {"type": "string", "description": "Singular resource name, e.g. recipe"},
            "id_prefix": {"type": "string", "description": "Optional 2-letter ID prefix, e.g. rp"},
            "description": {"type": "string"},
            "fields": {"type": "array", "items": {"type": "object"}},
            "policy": {"type": "object", "description": "Optional per-verb CEL access & proposal rules ({ read, create, update, delete })."}}}},
        {"name": "update_schema",
         "description": "Update an existing dynamic AEP collection's description, type_name, fields, or CEL policy (admin only).",
         "inputSchema": {"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string", "description": "Existing collection name"},
            "type_name": {"type": "string"},
            "id_prefix": {"type": "string"},
            "description": {"type": "string"},
            "fields": {"type": "array", "items": {"type": "object"}},
            "policy": {"type": ["object", "null"]}}}},
        {"name": "delete_schema",
         "description": "Delete a custom dynamic AEP collection (admin only). Refuses 'people' or referenced collections; pass force: true to delete even with live records.",
         "inputSchema": {"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string"},
            "force": {"type": "boolean"}}}},
        {"name": "search_records",
         "description": "Full-text search (FTS5) across all collections you have permission to read.",
         "inputSchema": {"type": "object", "required": ["query"], "properties": {
            "query": {"type": "string"},
            "collection": {"type": "string"},
            "limit": {"type": "integer"}}}},
        {"name": "list_records",
         "description": "List records in a collection with optional AEP-160 CEL filter and ordering.",
         "inputSchema": {"type": "object", "required": ["collection"], "properties": {
            "collection": {"type": "string"},
            "filter": {"type": "string"},
            "order_by": {"type": "string"},
            "max_page_size": {"type": "integer"}}}},
        {"name": "get_record",
         "description": "Fetch a single record by canonical AEP-122 path along with its cross-collection links.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"}}}},
        {"name": "read_blob",
         "description": "Read a content-addressed file blob (requires blobs:read).",
         "inputSchema": {"type": "object", "required": ["blob"], "properties": {
            "blob": {"type": "string"},
            "max_chars": {"type": "integer"}}}},
        {"name": "list_links",
         "description": "List typed cross-collection links touching a record path.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"},
            "rel": {"type": "string"},
            "direction": {"type": "string", "enum": ["both", "from", "to"]}}}},
        {"name": "create_record",
         "description": "Create a record in a collection (returns the record or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["collection", "body"], "properties": {
            "collection": {"type": "string"},
            "id": {"type": "string"},
            "body": {"type": "object"}}}},
        {"name": "update_record",
         "description": "Update a record via RFC 7396 JSON Merge Patch (returns the record or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["path", "patch"], "properties": {
            "path": {"type": "string"},
            "patch": {"type": "object"},
            "if_match": {"type": "string"}}}},
        {"name": "delete_record",
         "description": "Soft-delete a record (returns the record or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"},
            "if_match": {"type": "string"}}}},
        {"name": "propose_changes",
         "description": "Submit an atomic multi-op Proposal (1..=100 record, link, schema, or blob changes; supports $ref:N intra-batch links). Returns an AEP-151 Operation (done: false) awaiting human review.",
         "inputSchema": {"type": "object", "required": ["changes"], "properties": {
            "title": {"type": "string"},
            "reason": {"type": "string"},
            "derived_from": {"type": "array", "items": {"type": "string"}},
            "changes": {"type": "array", "items": {"type": "object"}}}}},
        {"name": "list_operations",
         "description": "List your AEP-151 Long-Running Operations (optionally filtered by done=false|true).",
         "inputSchema": {"type": "object", "properties": {
            "done": {"type": "boolean"},
            "max_page_size": {"type": "integer"}}}},
        {"name": "get_operation",
         "description": "Inspect the current state of an AEP-151 Operation (done, response, or error).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Operation path or id, e.g. operations/op123"}}}},
        {"name": "cancel_operation",
         "description": "Cancel an in-progress Operation and withdraw its linked Proposal.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Operation path or id, e.g. operations/op123"}}}},
        {"name": "list_groups",
         "description": "List subject groups (people, apps/agents, and nested groups) used in ownership and CEL policies.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_grants",
         "description": "List active per-record, per-collection, or per-blob grants visible to you.",
         "inputSchema": {"type": "object", "properties": {
            "subject": {"type": "string"},
            "resource": {"type": "string"},
            "effect": {"type": "string", "enum": ["allow", "require_proposal", "deny"]}}}},
        {"name": "create_grant",
         "description": "Create an allow, require_proposal, or deny grant on a record, collection, or blob (requires grants:manage for apps/agents and obeys anti-escalation).",
         "inputSchema": {"type": "object", "required": ["subject", "resource"], "properties": {
            "subject": {"type": "string"},
            "resource": {"type": "string"},
            "verbs": {"type": "array", "items": {"type": "string"}},
            "effect": {"type": "string", "enum": ["allow", "require_proposal", "deny"]},
            "fields": {"type": "array", "items": {"type": "string"}},
            "condition": {"type": "string"},
            "expire_time": {"type": "string"}}}},
        {"name": "revoke_grant",
         "description": "Revoke an existing grant by id or path (grants/<id>).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Grant path or id, e.g. grants/gr123"}}}},
        {"name": "explain_policy",
         "description": "Dry-run policy simulator (admin only) returning effective decision, redacted_fields, sql_pushdown, and rule trace.",
         "inputSchema": {"type": "object", "required": ["actor", "verb", "resource"], "properties": {
            "actor": {"type": "string", "description": "Actor path, e.g. people/sam or apps/claude"},
            "verb": {"type": "string", "enum": ["read", "create", "update", "extend", "delete"]},
            "resource": {"type": "string", "description": "Record path (notes/n1) or collection (notes)"},
            "input": {"type": "object"}}}}
    ]);
    if let Some(items) = list.as_array_mut() {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let is_read_only = matches!(
                name,
                "describe_homebase"
                    | "list_schemas"
                    | "search_records"
                    | "list_records"
                    | "get_record"
                    | "read_blob"
                    | "list_links"
                    | "list_operations"
                    | "get_operation"
                    | "list_groups"
                    | "list_grants"
                    | "explain_policy"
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
         "description": "A complete, working example app to start from: documents, grocery-list, people, receipts, or recipes. Without a name, lists them.",
         "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string", "enum": ["documents", "grocery-list", "people", "receipts", "recipes"]}}}},
        {"name": "describe_homestead",
         "description": "This Homestead's registered collections (people plus app-defined schemas) and installed apps with their permissions, extension namespaces, handlers and surfaces.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_schemas",
         "description": "List all registered household collections and their field schemas.",
         "inputSchema": {"type": "object", "properties": {}}},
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
         "description": "Create a real household record directly in a collection where you have direct write permission (all writes are audited with 1-click Undo).",
         "inputSchema": {"type": "object", "required": ["collection", "body"], "properties": {
            "collection": {"type": "string"},
            "id": {"type": "string", "description": "Optional lowercase record id"},
            "body": {"type": "object", "description": "Record fields matching the collection schema"}}}},
        {"name": "update_record",
         "description": "Update a real household record via JSON Merge Patch (returns the updated record or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["path", "patch"], "properties": {
            "path": {"type": "string", "description": "Record path, e.g. grocery_items/gr123"},
            "patch": {"type": "object", "description": "Fields to merge or null to clear"},
            "if_match": {"type": "string", "description": "Optional ETag for optimistic concurrency"}}}},
        {"name": "delete_record",
         "description": "Soft-delete a record (returns the record or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Record path, e.g. grocery_items/gr123"},
            "if_match": {"type": "string", "description": "Optional ETag for optimistic concurrency"}}}},
        {"name": "propose_changes",
         "description": "Submit an atomic multi-op Proposal (1..=100 record, link, schema, or blob changes; supports $ref:N intra-batch links). Returns an AEP-151 Operation (done: false) awaiting human review.",
         "inputSchema": {"type": "object", "required": ["changes"], "properties": {
            "title": {"type": "string"},
            "reason": {"type": "string"},
            "derived_from": {"type": "array", "items": {"type": "string"}},
            "changes": {"type": "array", "items": {"type": "object"}}}}},
        {"name": "list_operations",
         "description": "List your AEP-151 Long-Running Operations (optionally filtered by done=false|true).",
         "inputSchema": {"type": "object", "properties": {
            "done": {"type": "boolean"},
            "max_page_size": {"type": "integer"}}}},
        {"name": "get_operation",
         "description": "Inspect the current state of an AEP-151 Operation (done, response, or error).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Operation path or id, e.g. operations/op123"}}}},
        {"name": "cancel_operation",
         "description": "Cancel an in-progress Operation and withdraw its linked Proposal.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Operation path or id, e.g. operations/op123"}}}},
        {"name": "list_records",
         "description": "List real records in a collection you have permission to read (supports CEL filter and order_by).",
         "inputSchema": {"type": "object", "required": ["collection"], "properties": {
            "collection": {"type": "string"}, "filter": {"type": "string", "description": "CEL filter expression, e.g. title == \"Milk\""},
            "order_by": {"type": "string"}, "max_page_size": {"type": "integer"}}}},
        {"name": "list_groups",
         "description": "List subject groups (people, apps/agents, and nested groups) used in ownership and CEL policies.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_grants",
         "description": "List active per-record, per-collection, or per-blob grants visible to you.",
         "inputSchema": {"type": "object", "properties": {
            "subject": {"type": "string"},
            "resource": {"type": "string"},
            "effect": {"type": "string", "enum": ["allow", "require_proposal", "deny"]}}}},
        {"name": "create_grant",
         "description": "Create an allow, require_proposal, or deny grant on a record, collection, or blob (requires grants:manage for apps/agents and obeys anti-escalation).",
         "inputSchema": {"type": "object", "required": ["subject", "resource"], "properties": {
            "subject": {"type": "string"},
            "resource": {"type": "string"},
            "verbs": {"type": "array", "items": {"type": "string"}},
            "effect": {"type": "string", "enum": ["allow", "require_proposal", "deny"]},
            "fields": {"type": "array", "items": {"type": "string"}},
            "condition": {"type": "string"},
            "expire_time": {"type": "string"}}}},
        {"name": "revoke_grant",
         "description": "Revoke an existing grant by id or path (grants/<id>).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string", "description": "Grant path or id, e.g. grants/gr123"}}}},
        {"name": "explain_policy",
         "description": "Dry-run policy simulator (admin only) returning effective decision, redacted_fields, sql_pushdown, and rule trace.",
         "inputSchema": {"type": "object", "required": ["actor", "verb", "resource"], "properties": {
            "actor": {"type": "string", "description": "Actor path, e.g. people/sam or apps/claude"},
            "verb": {"type": "string", "enum": ["read", "create", "update", "extend", "delete"]},
            "resource": {"type": "string", "description": "Record path (notes/n1) or collection (notes)"},
            "input": {"type": "object"}}}}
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
            "as": {"type": "string", "description": "Optional sandbox person for the signed preview link, e.g. people/sandbox-admin (default), people/sam (member), or people/june (guest)."}}}}
    ]);
    if let Some(items) = list.as_array_mut() {
        if let Some(extra) = builder_tools.as_array() {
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
                    | "search_records"
                    | "get_record"
                    | "read_blob"
                    | "list_links"
                    | "list_records"
                    | "list_operations"
                    | "get_operation"
                    | "list_groups"
                    | "list_grants"
                    | "explain_policy"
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

const MCP_SESSION_HEADER: &str = "mcp-session-id";
const MCP_SESSION_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MCP_MAX_SESSIONS: usize = 2_000;
const MCP_MAX_SUBSCRIPTIONS_PER_SESSION: usize = 512;

struct McpSession {
    principal_path: String,
    subscriptions: HashSet<String>,
    last_active: Instant,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
}

/// Lightweight in-memory registry of active MCP Streamable HTTP sessions.
///
/// Tracks per-session resource subscriptions (explicit via `resources/subscribe`
/// and auto-subscribed pending AEP-151 operations) plus a shutdown trigger for
/// `DELETE /mcp`.
#[derive(Default)]
pub(crate) struct McpSessions {
    inner: Mutex<HashMap<String, McpSession>>,
}

impl McpSessions {
    fn prune_locked(map: &mut HashMap<String, McpSession>) {
        let now = Instant::now();
        map.retain(|_, s| now.duration_since(s.last_active) < MCP_SESSION_TTL);
        while map.len() >= MCP_MAX_SESSIONS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, s)| s.last_active)
                .map(|(k, _)| k.clone())
            {
                if let Some(removed) = map.remove(&oldest) {
                    let _ = removed.shutdown_tx.send(true);
                }
            } else {
                break;
            }
        }
    }

    pub(crate) fn create(&self, principal_path: &str) -> String {
        let id = format!("mcps_{}", ids::random(24));
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        Self::prune_locked(&mut map);
        map.insert(
            id.clone(),
            McpSession {
                principal_path: principal_path.to_string(),
                subscriptions: HashSet::new(),
                last_active: Instant::now(),
                shutdown_tx,
            },
        );
        id
    }

    pub(crate) fn touch_and_verify(&self, session_id: &str, principal_path: &str) -> bool {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let Some(s) = map.get_mut(session_id) else {
            return false;
        };
        if s.principal_path != principal_path || s.last_active.elapsed() >= MCP_SESSION_TTL {
            return false;
        }
        s.last_active = Instant::now();
        true
    }

    pub(crate) fn subscribe(&self, session_id: &str, principal_path: &str, uri: String) -> bool {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let Some(s) = map.get_mut(session_id) else {
            return false;
        };
        if s.principal_path != principal_path || s.last_active.elapsed() >= MCP_SESSION_TTL {
            return false;
        }
        s.last_active = Instant::now();
        if s.subscriptions.len() < MCP_MAX_SUBSCRIPTIONS_PER_SESSION {
            s.subscriptions.insert(uri);
        }
        true
    }

    pub(crate) fn unsubscribe(&self, session_id: &str, principal_path: &str, uri: &str) -> bool {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let Some(s) = map.get_mut(session_id) else {
            return false;
        };
        if s.principal_path != principal_path || s.last_active.elapsed() >= MCP_SESSION_TTL {
            return false;
        }
        s.last_active = Instant::now();
        s.subscriptions.remove(uri);
        true
    }

    pub(crate) fn snapshot_subscriptions(
        &self,
        session_id: &str,
        principal_path: &str,
    ) -> Option<HashSet<String>> {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let s = map.get_mut(session_id)?;
        if s.principal_path != principal_path || s.last_active.elapsed() >= MCP_SESSION_TTL {
            return None;
        }
        s.last_active = Instant::now();
        Some(s.subscriptions.clone())
    }

    pub(crate) fn subscribe_shutdown(
        &self,
        session_id: &str,
        principal_path: &str,
    ) -> Option<tokio::sync::watch::Receiver<bool>> {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let s = map.get_mut(session_id)?;
        if s.principal_path != principal_path || s.last_active.elapsed() >= MCP_SESSION_TTL {
            return None;
        }
        s.last_active = Instant::now();
        Some(s.shutdown_tx.subscribe())
    }

    pub(crate) fn remove(&self, session_id: &str, principal_path: &str) -> bool {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        let owned = map
            .get(session_id)
            .is_some_and(|s| s.principal_path == principal_path);
        if !owned {
            return false;
        }
        if let Some(removed) = map.remove(session_id) {
            let _ = removed.shutdown_tx.send(true);
            return true;
        }
        false
    }
}

/// Live data/operation URIs addressable via `resources/read`, `resources/subscribe`,
/// and `notifications/resources/updated`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum McpResourceUri {
    Collection(String),
    Record(String, String),
    Operation(String),
}

impl McpResourceUri {
    fn parse(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("homebase://")?;
        if rest.contains("..") || rest.contains('\\') {
            return None;
        }
        if let Some(coll) = rest.strip_prefix("collections/") {
            if coll.is_empty() || coll.contains('/') {
                return None;
            }
            return Some(Self::Collection(coll.to_string()));
        }
        if let Some(rec) = rest.strip_prefix("records/") {
            let (coll, id) = rec.split_once('/')?;
            if coll.is_empty() || id.is_empty() || id.contains('/') {
                return None;
            }
            return Some(Self::Record(coll.to_string(), id.to_string()));
        }
        if let Some(op_id) = rest.strip_prefix("operations/") {
            if op_id.is_empty() || op_id.contains('/') {
                return None;
            }
            return Some(Self::Operation(op_id.to_string()));
        }
        None
    }

    fn canonical(&self) -> String {
        match self {
            Self::Collection(c) => format!("homebase://collections/{c}"),
            Self::Record(c, id) => format!("homebase://records/{c}/{id}"),
            Self::Operation(id) => format!("homebase://operations/{id}"),
        }
    }
}

fn with_mcp_headers(mut res: Response, protocol_version: &str, session_id: Option<&str>) -> Response {
    if let Ok(v) = HeaderValue::from_str(protocol_version) {
        res.headers_mut()
            .insert(header::HeaderName::from_static("mcp-protocol-version"), v);
    }
    if let Some(sid) = session_id {
        if let Ok(v) = HeaderValue::from_str(sid) {
            res.headers_mut()
                .insert(header::HeaderName::from_static(MCP_SESSION_HEADER), v);
        }
    }
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn session_id_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn authenticate_mcp(
    hub: &Hub,
    headers: &HeaderMap,
) -> std::result::Result<Principal, Box<Response>> {
    let who = match require(hub, headers) {
        Ok(w) => w,
        // Points MCP clients at how to sign in.
        Err(e) if e.0.is_unauthenticated() => {
            return Err(Box::new(crate::oauth::challenge(hub, headers, e)))
        }
        Err(e) => return Err(Box::new(e.into_response())),
    };
    if matches!(
        who,
        Principal::Share { .. }
            | Principal::Person {
                role: homestead_core::Role::Guest,
                ..
            }
            | Principal::App {
                person: Some((_, homestead_core::Role::Guest)),
                ..
            }
    ) {
        return Err(Box::new(
            crate::ApiError(Error::PermissionDenied(
                "guests cannot use the MCP endpoint".into(),
            ))
            .into_response(),
        ));
    }
    Ok(who)
}

fn accepts_event_stream(headers: &HeaderMap) -> bool {
    let Some(raw) = headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let lower = raw.to_ascii_lowercase();
    lower.contains("text/event-stream") || lower.contains("*/*")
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

/// `GET /mcp`: MCP Streamable HTTP server-initiated SSE stream.
///
/// - Unauthenticated callers receive the RFC 9728 OAuth challenge.
/// - Authenticated callers open an SSE stream pushing JSON-RPC 2.0 notifications:
///   - `notifications/resources/updated` for subscribed `homebase://collections/*`,
///     `homebase://records/*`, and `homebase://operations/*` (including auto-subscribed
///     pending AEP-151 operations created inside the session).
///   - `notifications/resources/list_changed` when collection schemas change.
/// - Supports `Last-Event-ID` lossless resumption, live Permissions v2 (`is_agent = true`)
///   filtering, instant session teardown via `DELETE /mcp`, and immediate stream closure
///   if the bearer token is revoked.
pub async fn handle_get(State(hub): State<AppState>, headers: HeaderMap) -> Response {
    let proto = requested_protocol_version(&headers);
    let who = match authenticate_mcp(&hub, &headers) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    if !accepts_event_stream(&headers) {
        let res = (
            StatusCode::NOT_ACCEPTABLE,
            "GET /mcp requires Accept: text/event-stream",
        )
            .into_response();
        return with_mcp_headers(res, proto, None);
    }
    let Some(token_str) = raw_token(&headers).map(str::to_string) else {
        return crate::oauth::challenge(
            &hub,
            &headers,
            crate::ApiError(Error::Unauthenticated("sign in first".into())),
        );
    };

    let session_id = session_id_header(&headers).map(str::to_string);
    let mut shutdown_rx = match session_id.as_deref() {
        Some(sid) => match hub.mcp_sessions.subscribe_shutdown(sid, &who.path()) {
            Some(rx) => Some(rx),
            None => {
                let res = (StatusCode::NOT_FOUND, "unknown or expired MCP session").into_response();
                return with_mcp_headers(res, proto, None);
            }
        },
        None => None,
    };

    let resume_cursor: Option<i64> = match headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match raw.parse::<i64>() {
            Ok(c) => Some(c),
            Err(_) => {
                let res = (
                    StatusCode::BAD_REQUEST,
                    "Last-Event-ID must be an integer cursor",
                )
                    .into_response();
                return with_mcp_headers(res, proto, session_id.as_deref());
            }
        },
        None => None,
    };

    // Subscribe to all buses BEFORE reading `latest_change()` so zero commits slip through.
    let mut changes_rx = hub.subscribe_changes();
    let mut schema_rx = hub.subscribe_schema_changes();
    let mut tools_rx = hub.subscribe_tools_changes();
    let initial_cursor = match resume_cursor {
        Some(c) => c,
        None => match hub.store.latest_change() {
            Ok(c) => c,
            Err(e) => return crate::ApiError(e).into_response(),
        },
    };

    let (tx, mpsc_rx) = tokio::sync::mpsc::channel::<std::result::Result<Event, Infallible>>(64);
    let hub_bg = hub.clone();
    let session_id_bg = session_id.clone();

    tokio::spawn(async move {
        // Flush response headers immediately with a spec-safe SSE comment frame.
        if tx.send(Ok(Event::default().comment("ready"))).await.is_err() {
            return;
        }

        let mut cursor = initial_cursor;
        let mut active_principal = who;
        let mut drain_immediately = resume_cursor.is_some();

        let mut auth_tick = tokio::time::interval(Duration::from_secs(20));
        auth_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        auth_tick.tick().await;

        loop {
            let mut schema_bumped = false;
            let mut tools_bumped = false;
            if !drain_immediately {
                tokio::select! {
                    biased;
                    _ = tx.closed() => return,
                    _ = async {
                        if let Some(ref mut srx) = shutdown_rx {
                            while !*srx.borrow() {
                                if srx.changed().await.is_err() {
                                    break;
                                }
                            }
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => return,
                    changed = changes_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    changed = schema_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        schema_bumped = true;
                    }
                    changed = tools_rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        tools_bumped = true;
                    }
                    _ = auth_tick.tick() => {
                        match hub_bg.store.authenticate(&token_str) {
                            Ok(fresh) => active_principal = fresh,
                            Err(_) => return,
                        }
                        if let Some(ref sid) = session_id_bg {
                            if !hub_bg.mcp_sessions.touch_and_verify(sid, &active_principal.path()) {
                                return;
                            }
                        }
                        continue;
                    }
                }

                // Re-authenticate on every wakeup so revoked/expired tokens stop receiving immediately.
                match hub_bg.store.authenticate(&token_str) {
                    Ok(fresh) => active_principal = fresh,
                    Err(_) => return,
                }
            }
            drain_immediately = false;

            if schema_bumped {
                let msg = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/resources/list_changed"
                });
                let ev = Event::default().event("message").data(msg.to_string());
                if tx.send(Ok(ev)).await.is_err() {
                    return;
                }
            }

            if tools_bumped {
                let msg = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/tools/list_changed"
                });
                let ev = Event::default().event("message").data(msg.to_string());
                if tx.send(Ok(ev)).await.is_err() {
                    return;
                }
            }

            // Drain any new change rows since `cursor`.
            loop {
                let subs = match session_id_bg.as_deref() {
                    Some(sid) => match hub_bg
                        .mcp_sessions
                        .snapshot_subscriptions(sid, &active_principal.path())
                    {
                        Some(set) => Some(set),
                        None => return,
                    },
                    None => None,
                };

                let rows = match hub_bg.store.changes_after(cursor, 200) {
                    Ok(r) => r,
                    Err(_) => return,
                };
                if rows.is_empty() {
                    break;
                }
                let scanned_all = rows.len() < 200;
                let actor = match hub_bg.store.actor_context(&active_principal) {
                    Ok(a) => a.as_agent_channel(),
                    Err(_) => return,
                };

                for row in rows {
                    cursor = row.seq;
                    let notifications = match mcp_notifications_for_row(
                        &hub_bg,
                        &active_principal,
                        &actor,
                        subs.as_ref(),
                        &row,
                    ) {
                        Ok(list) => list,
                        Err(_) => continue,
                    };
                    for msg in notifications {
                        let ev = Event::default()
                            .id(row.seq.to_string())
                            .event("message")
                            .data(msg.to_string());
                        if tx.send(Ok(ev)).await.is_err() {
                            return;
                        }
                    }
                }
                if scanned_all {
                    break;
                }
            }
        }
    });

    let mut resp = Sse::new(MpscEventStream { rx: mpsc_rx })
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(20))
                .text("keepalive"),
        )
        .into_response();
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(proto) {
        h.insert(header::HeaderName::from_static("mcp-protocol-version"), v);
    }
    if let Some(ref sid) = session_id {
        if let Ok(v) = HeaderValue::from_str(sid) {
            h.insert(header::HeaderName::from_static(MCP_SESSION_HEADER), v);
        }
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-transform"),
    );
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

fn mcp_notifications_for_row(
    hub: &Hub,
    who: &Principal,
    actor: &homestead_core::ActorContext,
    subs: Option<&HashSet<String>>,
    row: &homestead_core::feed::ChangeRow,
) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    if row.collection == "operations" {
        // Callers receive newly created operations (`done: false`) synchronously from
        // `tools/call`; notify asynchronously when the operation updates (e.g. approved,
        // rejected, or cancelled).
        if row.op == "create" {
            return Ok(out);
        }
        let op_actor = row
            .snapshot
            .get("metadata")
            .and_then(|m| m.get("actor"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let is_admin = matches!(
            who,
            Principal::Superuser { .. }
                | Principal::Person {
                    role: homestead_core::Role::Admin,
                    ..
                }
        );
        if !is_admin && who.path() != op_actor {
            return Ok(out);
        }
        let uri = format!("homebase://operations/{}", row.id);
        let should_notify = match subs {
            Some(set) => set.contains(&uri),
            None => who.path() == op_actor,
        };
        if should_notify {
            let done = row
                .snapshot
                .get("done")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            out.push(json!({
                "jsonrpc": "2.0",
                "method": "notifications/resources/updated",
                "params": {
                    "uri": uri,
                    "_meta": {
                        "seq": row.seq,
                        "op": row.op,
                        "done": done,
                    }
                }
            }));
        }
        return Ok(out);
    }

    let Some(set) = subs else {
        return Ok(out);
    };
    let record_uri = format!("homebase://records/{}/{}", row.collection, row.id);
    let coll_uri = format!("homebase://collections/{}", row.collection);
    let sub_rec = set.contains(&record_uri);
    let sub_coll = set.contains(&coll_uri);
    if !sub_rec && !sub_coll {
        return Ok(out);
    }

    if let Principal::App { scopes, .. } = who {
        if !app_allows_record_verb(scopes, &row.collection, RecordVerb::Read) {
            return Ok(out);
        }
    }

    let visible_now = if row.op != "delete" {
        hub.store.can_read_snapshot_with_actor(
            who,
            actor,
            &row.collection,
            &row.collection,
            &row.snapshot,
        )?
    } else {
        false
    };

    let event_op = if visible_now {
        row.op.as_str()
    } else {
        let was_visible = if row.op == "delete" {
            hub.store.can_read_snapshot_with_actor(
                who,
                actor,
                &row.collection,
                &row.collection,
                &row.snapshot,
            )?
        } else {
            let before = hub.store.snapshot_at_before(
                &row.collection,
                &row.id,
                row.revision - 1,
                row.seq,
            )?;
            match before.as_ref() {
                Some(prev) if prev.get("delete_time").is_none() => hub
                    .store
                    .can_read_snapshot_with_actor(who, actor, &row.collection, &row.collection, prev)?,
                _ => false,
            }
        };
        if !was_visible {
            return Ok(out);
        }
        "remove"
    };

    let record_path = format!("{}/{}", row.collection, row.id);
    if sub_rec {
        out.push(json!({
            "jsonrpc": "2.0",
            "method": "notifications/resources/updated",
            "params": {
                "uri": record_uri,
                "_meta": {
                    "seq": row.seq,
                    "op": event_op,
                    "record": record_path,
                }
            }
        }));
    }
    if sub_coll {
        out.push(json!({
            "jsonrpc": "2.0",
            "method": "notifications/resources/updated",
            "params": {
                "uri": coll_uri,
                "_meta": {
                    "seq": row.seq,
                    "op": event_op,
                    "record": record_path,
                }
            }
        }));
    }
    Ok(out)
}

/// `DELETE /mcp`: Terminates an MCP Streamable HTTP session (`Mcp-Session-Id`)
/// and closes any open `GET /mcp` SSE stream bound to it.
pub async fn handle_delete(State(hub): State<AppState>, headers: HeaderMap) -> Response {
    let proto = requested_protocol_version(&headers);
    let who = match authenticate_mcp(&hub, &headers) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    let Some(sid) = session_id_header(&headers) else {
        let res = (
            StatusCode::BAD_REQUEST,
            "Mcp-Session-Id header is required",
        )
            .into_response();
        return with_mcp_headers(res, proto, None);
    };
    if hub.mcp_sessions.remove(sid, &who.path()) {
        with_mcp_headers(StatusCode::NO_CONTENT.into_response(), proto, None)
    } else {
        let res = (StatusCode::NOT_FOUND, "unknown or expired MCP session").into_response();
        with_mcp_headers(res, proto, None)
    }
}

/// `POST /mcp`
pub async fn handle(
    State(hub): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let who = match authenticate_mcp(&hub, &headers) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    let mut proto = requested_protocol_version(&headers);
    let req_session = session_id_header(&headers).map(str::to_string);
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return with_mcp_headers(
            rpc_err(Value::Null, -32700, "parse error"),
            proto,
            req_session.as_deref(),
        );
    };
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(json!({}));

    if method != "initialize" {
        if let Some(ref sid) = req_session {
            if !hub.mcp_sessions.touch_and_verify(sid, &who.path()) {
                let res = (StatusCode::NOT_FOUND, "unknown or expired MCP session").into_response();
                return with_mcp_headers(res, proto, None);
            }
        }
    }

    let Some(id) = id else {
        // A notification, such as notifications/initialized.
        return with_mcp_headers(
            StatusCode::ACCEPTED.into_response(),
            proto,
            req_session.as_deref(),
        );
    };
    let mut out_session = req_session;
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
            let sid = hub.mcp_sessions.create(&who.path());
            out_session = Some(sid);
            let (server_info, instructions) = if hub.has_apps() {
                (
                    json!({"name": "homestead", "title": "Homestead", "version": env!("CARGO_PKG_VERSION")}),
                    INSTRUCTIONS,
                )
            } else {
                (
                    json!({"name": "homebase", "title": "Homebase", "version": env!("CARGO_PKG_VERSION")}),
                    HOMEBASE_INSTRUCTIONS,
                )
            };
            let mut instructions = instructions.to_string();
            for ext in hub.extensions.mcp_extensions_snapshot() {
                if let Some(extra) = ext.instructions_append() {
                    if !extra.trim().is_empty() {
                        instructions.push_str("\n\n");
                        instructions.push_str(extra.trim());
                    }
                }
            }
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {"listChanged": true},
                        "resources": {"subscribe": true, "listChanged": true},
                        "prompts": {"listChanged": false},
                    },
                    "serverInfo": server_info,
                    "instructions": instructions,
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => {
            let mut tools_list = if hub.has_apps() {
                tools()
            } else {
                homebase_tools()
            };
            if let Some(arr) = tools_list.as_array_mut() {
                if let Ok(actions) = hub.store.list_mcp_actions() {
                    for action in actions {
                        let tool_name = crate::actions_api::mcp_tool_name_for_action(&action);
                        let desc = if !action.description.trim().is_empty() {
                            action.description.clone()
                        } else if !action.display_name.trim().is_empty() {
                            action.display_name.clone()
                        } else {
                            format!("Invoke custom action {}", action.path)
                        };
                        arr.push(json!({
                            "name": tool_name,
                            "description": desc,
                            "inputSchema": crate::actions_api::mcp_input_schema_for_action(&action),
                        }));
                    }
                }
                for local in hub.extensions.local_actions_snapshot() {
                    if !local.spec.expose_mcp {
                        continue;
                    }
                    let desc = if !local.spec.description.trim().is_empty() {
                        local.spec.description.clone()
                    } else if !local.spec.display_name.trim().is_empty() {
                        local.spec.display_name.clone()
                    } else {
                        format!("Invoke custom action actions/{}", local.spec.id)
                    };
                    arr.push(json!({
                        "name": local.spec.mcp_tool_name(),
                        "description": desc,
                        "inputSchema": local.spec.mcp_input_schema(),
                    }));
                }
                let hb = crate::library::HomebaseHandle { hub: hub.clone() };
                for ext in hub.extensions.mcp_extensions_snapshot() {
                    arr.extend(ext.tools(&hb, &who));
                }
            }
            rpc_ok(id, json!({"tools": tools_list}))
        }
        "resources/list" => rpc_ok(id, json!({"resources": list_resources(&hub, &who)})),
        "resources/templates/list" => rpc_ok(id, json!({"resourceTemplates": resource_templates()})),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match read_resource_dynamic(&hub, &who, uri) {
                Ok((mime, text)) => rpc_ok(
                    id,
                    json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}),
                ),
                Err(msg) => rpc_err(id, -32002, &msg),
            }
        }
        "resources/subscribe" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match out_session.as_deref() {
                None => rpc_err(
                    id,
                    -32602,
                    "resources/subscribe requires an active Mcp-Session-Id from initialize",
                ),
                Some(sid) => match validate_subscribe_uri(&hub, &who, uri) {
                    Ok(canonical) => {
                        hub.mcp_sessions.subscribe(sid, &who.path(), canonical);
                        rpc_ok(id, json!({}))
                    }
                    Err(e) => rpc_err(id, -32002, &e.to_string()),
                },
            }
        }
        "resources/unsubscribe" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match out_session.as_deref() {
                None => rpc_err(
                    id,
                    -32602,
                    "resources/unsubscribe requires an active Mcp-Session-Id from initialize",
                ),
                Some(sid) => {
                    let key = McpResourceUri::parse(uri)
                        .map(|u| u.canonical())
                        .unwrap_or_else(|| uri.to_string());
                    hub.mcp_sessions.unsubscribe(sid, &who.path(), &key);
                    rpc_ok(id, json!({}))
                }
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
                Ok(v) => {
                    // Auto-subscribe the active MCP session to any pending AEP-151 Operation
                    // so approval/rejection wakes up the agent on `GET /mcp` with zero polling.
                    if let Some(sid) = out_session.as_deref() {
                        if v.get("done") == Some(&Value::Bool(false)) {
                            if let Some(op_id) = v
                                .get("path")
                                .and_then(Value::as_str)
                                .and_then(|p| p.strip_prefix("operations/"))
                            {
                                hub.mcp_sessions.subscribe(
                                    sid,
                                    &who.path(),
                                    format!("homebase://operations/{op_id}"),
                                );
                            }
                        }
                    }
                    (serde_json::to_string_pretty(&v).unwrap_or_default(), false)
                }
                Err(e) => (e.to_string(), true),
            };
            rpc_ok(
                id,
                json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
            )
        }
        _ => rpc_err(id, -32601, &format!("no method {method}")),
    };
    with_mcp_headers(res, proto, out_session.as_deref())
}

fn s<'a>(args: &'a Value, name: &str) -> Result<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::invalid(format!("{name} is required")))
}

/// Text files plus optional base64 files, as the API's bundle format.
#[cfg(feature = "apps")]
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
#[cfg(feature = "apps")]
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
#[cfg(feature = "apps")]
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
    if !hub.has_apps()
        && matches!(
            name,
            "read_docs"
                | "get_example"
                | "describe_homestead"
                | "validate_app"
                | "create_sandbox"
                | "sandbox_install"
                | "sandbox_patch_files"
                | "sandbox_run_handler"
                | "sandbox_call"
                | "sandbox_open_share"
                | "sandbox_preview"
                | "get_app_files"
                | "list_registry_apps"
                | "get_registry_app_files"
        )
    {
        return Err(Error::NotFound(format!(
            "tool \"{name}\" is only available in Homestead app platform edition"
        )));
    }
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
            })),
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
        }
        "describe_homebase" => {
            let collections = hub.store.collections_for_edition(hub.edition())?;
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
                "edition": hub.edition().as_str(),
                "name": hub.store.setting("homestead_name")?,
                "openapi_url": format!("{}/v1/openapi.json", hub.origin()),
                "typescript_url": format!("{}/v1/types:typescript", hub.origin()),
                "collections": collections,
                "permissions": permissions,
                "can_read_blobs": who.can(Access::Read, "blobs"),
                "you": who.path(),
            }))
        }
        "create_schema" => {
            let decision = hub.store.evaluate_schema_policy(who, true);
            let spec: homestead_core::Collection = serde_json::from_value(args.clone())
                .map_err(|e| Error::invalid(format!("collection spec isn't valid: {e}")))?;
            match decision {
                homestead_core::Decision::Allow => {
                    let created = hub.store.register_collection(&spec, &who.path())?;
                    hub.store.log_auth(
                        &who.path(),
                        "type.create",
                        &format!("types/{}", created.name),
                    )?;
                    if hub.edition().has_apps() {
                        crate::pages::refresh_all_app_ide_files(hub);
                    }
                    serde_json::to_value(created).map_err(|e| Error::Internal(e.to_string()))
                }
                homestead_core::Decision::RequireProposal { reason } => {
                    let actor = hub.store.actor_context(who)?.as_agent_channel();
                    let (_, op) = hub.store.create_proposal(
                        who,
                        &actor,
                        homestead_core::CreateProposalInput {
                            title: String::new(),
                            reason: String::new(),
                            policy_reason: reason,
                            derived_from: Vec::new(),
                            changes: vec![homestead_core::ProposalChange::SchemaCreate {
                                spec: Box::new(spec),
                            }],
                            unwrap_single: true,
                        },
                    )?;
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
                homestead_core::Decision::Deny { reason } => Err(Error::PermissionDenied(reason)),
            }
        }
        "update_schema" => {
            let decision = hub.store.evaluate_schema_policy(who, true);
            let name = s(args, "name")?;
            let mut merged = hub.store.collection(name)?;
            if let Some(v) = args.get("type_name").and_then(Value::as_str) {
                merged.type_name = v.to_string();
            }
            if let Some(v) = args.get("id_prefix").and_then(Value::as_str) {
                merged.id_prefix = v.to_string();
            }
            if let Some(v) = args.get("description").and_then(Value::as_str) {
                merged.description = v.to_string();
            }
            if let Some(fields_val) = args.get("fields") {
                merged.fields = serde_json::from_value(fields_val.clone())
                    .map_err(|e| Error::invalid(format!("fields aren't valid: {e}")))?;
            }
            if let Some(policy_val) = args.get("policy") {
                merged.policy = if policy_val.is_null() {
                    None
                } else {
                    Some(
                        serde_json::from_value(policy_val.clone())
                            .map_err(|e| Error::invalid(format!("policy isn't valid: {e}")))?,
                    )
                };
            }
            match decision {
                homestead_core::Decision::Allow => {
                    let updated = hub.store.update_collection(&merged, &who.path())?;
                    hub.store.log_auth(
                        &who.path(),
                        "type.update",
                        &format!("types/{}", updated.name),
                    )?;
                    if hub.edition().has_apps() {
                        crate::pages::refresh_all_app_ide_files(hub);
                    }
                    serde_json::to_value(updated).map_err(|e| Error::Internal(e.to_string()))
                }
                homestead_core::Decision::RequireProposal { reason } => {
                    let actor = hub.store.actor_context(who)?.as_agent_channel();
                    let (_, op) = hub.store.create_proposal(
                        who,
                        &actor,
                        homestead_core::CreateProposalInput {
                            title: String::new(),
                            reason: String::new(),
                            policy_reason: reason,
                            derived_from: Vec::new(),
                            changes: vec![homestead_core::ProposalChange::SchemaUpdate {
                                name: name.to_string(),
                                patch: args.clone(),
                            }],
                            unwrap_single: true,
                        },
                    )?;
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
                homestead_core::Decision::Deny { reason } => Err(Error::PermissionDenied(reason)),
            }
        }
        "delete_schema" => {
            let decision = hub.store.evaluate_schema_policy(who, true);
            let name = s(args, "name")?;
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            match decision {
                homestead_core::Decision::Allow => {
                    hub.store.delete_collection_force(name, force)?;
                    hub.store
                        .log_auth(&who.path(), "type.delete", &format!("types/{name}"))?;
                    if hub.edition().has_apps() {
                        crate::pages::refresh_all_app_ide_files(hub);
                    }
                    Ok(json!({ "deleted": true, "name": name }))
                }
                homestead_core::Decision::RequireProposal { reason } => {
                    let actor = hub.store.actor_context(who)?.as_agent_channel();
                    let (_, op) = hub.store.create_proposal(
                        who,
                        &actor,
                        homestead_core::CreateProposalInput {
                            title: String::new(),
                            reason: String::new(),
                            policy_reason: reason,
                            derived_from: Vec::new(),
                            changes: vec![homestead_core::ProposalChange::SchemaDelete {
                                name: name.to_string(),
                                force,
                            }],
                            unwrap_single: true,
                        },
                    )?;
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
                homestead_core::Decision::Deny { reason } => Err(Error::PermissionDenied(reason)),
            }
        }
        "list_schemas" => {
            require_scope(who, "schema:read")?;
            Ok(json!({
                "collections": hub.store.collections_for_edition(hub.edition())?,
            }))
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
            if let Principal::App { scopes, .. } = who {
                if homestead_core::policy::scope_decision_for_record(
                    scopes,
                    collection,
                    homestead_core::access::RecordVerb::Create,
                )
                .is_deny()
                {
                    return Err(Error::PermissionDenied(format!(
                        "direct write is not enabled for `{collection}`; enable write access for this assistant in Settings"
                    )));
                }
            }
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let body = args
                .get("body")
                .or_else(|| args.get("record"))
                .cloned()
                .filter(Value::is_object)
                .ok_or_else(|| Error::invalid("body must be a JSON object"))?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::create_or_propose(hub, who, Some(&actor), collection, id, body).await? {
                crate::proposals::MutationOutcome::Immediate(res) => Ok(res.to_json()),
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "update_record" => {
            let path = s(args, "path")?;
            let (collection, id) = ops::split_path(path)?;
            if let Principal::App { scopes, .. } = who {
                if homestead_core::policy::scope_decision_for_record(
                    scopes,
                    collection,
                    homestead_core::access::RecordVerb::Update,
                )
                .is_deny()
                {
                    return Err(Error::PermissionDenied(format!(
                        "direct write is not enabled for `{collection}`; enable write access for this assistant in Settings"
                    )));
                }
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
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::update_or_propose(hub, who, Some(&actor), collection, id, patch, if_match)
                .await?
            {
                crate::proposals::MutationOutcome::Immediate(res) => Ok(res.to_json()),
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "delete_record" => {
            let path = s(args, "path")?;
            let (collection, id) = ops::split_path(path)?;
            if let Principal::App { scopes, .. } = who {
                if homestead_core::policy::scope_decision_for_record(
                    scopes,
                    collection,
                    homestead_core::access::RecordVerb::Delete,
                )
                .is_deny()
                {
                    return Err(Error::PermissionDenied(format!(
                        "direct write is not enabled for `{collection}`; enable write access for this assistant in Settings"
                    )));
                }
            }
            let if_match = args
                .get("if_match")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::delete_or_propose(hub, who, Some(&actor), collection, id, if_match).await? {
                crate::proposals::MutationOutcome::Immediate(res) => Ok(res.to_json()),
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "propose_changes" => {
            let title = args
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let derived_from: Vec<String> = args
                .get("derived_from")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let changes_val = args
                .get("changes")
                .cloned()
                .ok_or_else(|| Error::invalid("changes is required"))?;
            let changes: Vec<homestead_core::ProposalChange> = serde_json::from_value(changes_val)
                .map_err(|e| Error::invalid(format!("changes aren't valid: {e}")))?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let (prop, op) = hub.store.create_proposal(
                who,
                &actor,
                homestead_core::CreateProposalInput {
                    title,
                    reason,
                    policy_reason: String::new(),
                    derived_from,
                    changes,
                    unwrap_single: false,
                },
            )?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.create", &prop.path);
            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
        }
        "list_operations" => {
            let done = args.get("done").and_then(Value::as_bool);
            let limit = args
                .get("max_page_size")
                .and_then(Value::as_i64)
                .unwrap_or(50);
            let results = hub.store.list_operations(who, done, limit)?;
            Ok(json!({ "results": results }))
        }
        "get_operation" => {
            let path = s(args, "path")?;
            let op = hub.store.get_operation(who, path)?;
            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
        }
        "cancel_operation" => {
            let path = s(args, "path")?;
            let op = hub.store.cancel_operation(who, path)?;
            let _ = hub
                .store
                .log_auth(&who.path(), "operation.cancel", &op.path);
            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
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
        "list_groups" => {
            if let Principal::App { scopes, .. } = who {
                if !scopes
                    .iter()
                    .any(|sc| matches!(sc.as_str(), "groups:read" | "groups:write" | "*:read" | "*:write"))
                {
                    return Err(Error::PermissionDenied(format!(
                        "{} needs groups:read scope",
                        who.path()
                    )));
                }
            } else if matches!(who, Principal::Person { role: homestead_core::Role::Guest, .. } | Principal::Share { .. }) {
                return Err(Error::PermissionDenied("guests cannot list groups".into()));
            }
            let results = hub.store.list_groups()?;
            Ok(json!({ "results": results }))
        }
        "list_grants" => {
            let actor = hub.store.actor_context(who)?;
            let results = hub.store.list_grants(
                who,
                &actor,
                args.get("subject").and_then(Value::as_str),
                args.get("resource").and_then(Value::as_str),
                args.get("effect").and_then(Value::as_str),
            )?;
            Ok(json!({ "results": results }))
        }
        "create_grant" => {
            let subject = s(args, "subject")?.to_string();
            let resource = s(args, "resource")?.to_string();
            let verbs: Vec<String> = match args.get("verbs") {
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|_| Error::invalid("verbs must be an array of strings"))?,
                None => vec!["read".into()],
            };
            let effect = match args.get("effect").and_then(Value::as_str) {
                Some(raw) => homestead_core::GrantEffect::parse(raw)?,
                None => homestead_core::GrantEffect::Allow,
            };
            let fields: Option<Vec<String>> = match args.get("fields") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|_| Error::invalid("fields must be an array of strings"))?,
                ),
            };
            let condition = args
                .get("condition")
                .and_then(Value::as_str)
                .map(str::to_string);
            let expire_time = args
                .get("expire_time")
                .and_then(Value::as_str)
                .map(str::to_string);
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let grant = hub.store.create_grant(
                who,
                &actor,
                homestead_core::CreateGrantInput {
                    subject,
                    resource,
                    verbs,
                    effect,
                    fields,
                    condition,
                    expire_time,
                },
            )?;
            let _ = hub.store.log_auth(&who.path(), "grant.create", &grant.path);
            serde_json::to_value(grant).map_err(|e| Error::Internal(e.to_string()))
        }
        "revoke_grant" => {
            let path = s(args, "path")?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            hub.store.delete_grant(who, &actor, path)?;
            let _ = hub.store.log_auth(&who.path(), "grant.revoke", path);
            Ok(json!({ "revoked": true, "path": path }))
        }
        "explain_policy" => {
            who.require_admin()?;
            let req = homestead_core::ExplainPolicyInput {
                actor: s(args, "actor")?.to_string(),
                verb: s(args, "verb")?.to_string(),
                resource: s(args, "resource")?.to_string(),
                input: args.get("input").cloned(),
            };
            let res = hub.store.explain_policy(&req)?;
            serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))
        }
        #[cfg(feature = "apps")]
        "validate_app" => {
            require_scope(who, "schema:read")?;
            let files = homestead_core::app::decode_files(&bundle_body(args)?)?;
            serde_json::to_value(hub.store.preview_install(&files)?)
                .map_err(|e| Error::Internal(e.to_string()))
        }
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        #[cfg(feature = "apps")]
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
        other => {
            if other.starts_with("action_") {
                if let Some(local) = hub.extensions.find_local_action_by_mcp_tool(other) {
                    let mut input = args.clone();
                    let record_id = if local.spec.scope == homestead_core::ActionScope::Record {
                        let rid = input
                            .as_object_mut()
                            .and_then(|o| o.remove("record_id"))
                            .and_then(|v| v.as_str().map(str::to_string))
                            .ok_or_else(|| Error::invalid("record_id is required"))?;
                        Some(rid)
                    } else {
                        None
                    };
                    let actor = hub.store.actor_context(who)?.as_agent_channel();
                    return match crate::library::invoke_local_action(
                        hub,
                        who,
                        &actor,
                        &local,
                        record_id.as_deref(),
                        input,
                    )
                    .await?
                    {
                        crate::proposals::MutationOutcome::Immediate(val) => Ok(val),
                        crate::proposals::MutationOutcome::Pending(op) => {
                            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                        }
                    };
                }
                if let Ok(actions) = hub.store.list_mcp_actions() {
                    if let Some(action) = actions
                        .into_iter()
                        .find(|a| crate::actions_api::mcp_tool_name_for_action(a) == other)
                    {
                        let mut input = args.clone();
                        let record_id = if action.scope == homestead_core::ActionScope::Record {
                            let rid = input
                                .as_object_mut()
                                .and_then(|o| o.remove("record_id"))
                                .and_then(|v| v.as_str().map(str::to_string))
                                .ok_or_else(|| Error::invalid("record_id is required"))?;
                            Some(rid)
                        } else {
                            None
                        };
                        let actor = hub.store.actor_context(who)?.as_agent_channel();
                        return match crate::actions_api::invoke_action(
                            hub,
                            who,
                            &actor,
                            &action,
                            record_id.as_deref(),
                            input,
                        )
                        .await?
                        {
                            crate::proposals::MutationOutcome::Immediate(val) => Ok(val),
                            crate::proposals::MutationOutcome::Pending(op) => {
                                serde_json::to_value(op)
                                    .map_err(|e| Error::Internal(e.to_string()))
                            }
                        };
                    }
                }
            }
            let hb = crate::library::HomebaseHandle { hub: hub.clone() };
            for ext in hub.extensions.mcp_extensions_snapshot() {
                if let Some(res) = ext.call_tool(&hb, who, other, args).await {
                    return res;
                }
            }
            let _ = Access::Read;
            Err(Error::NotFound(format!("no tool named {other}")))
        }
    }
}

#[cfg(feature = "apps")]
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

#[cfg(feature = "apps")]
fn bump_semver_patch(v: &str) -> String {
    let (maj, min, pat) = homestead_core::app::version_key(v);
    format!("{maj}.{min}.{}", pat.saturating_add(1))
}

/// A preview link that signs the page in as the sandbox's admin (or a chosen
/// sandbox person), so it works in a browser straight away.
#[cfg(feature = "apps")]
fn signed_preview(
    hub: &Hub,
    who: &Principal,
    sandbox: &str,
    app: &str,
    path: &str,
) -> Result<String> {
    signed_preview_as(hub, who, sandbox, app, path, None)
}

#[cfg(feature = "apps")]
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

/// Lists static docs/examples (in Homestead edition) plus every collection
/// readable by `who` as a live `homebase://collections/{name}` resource.
fn list_resources(hub: &Hub, who: &Principal) -> Vec<Value> {
    let mut out = Vec::new();
    if hub.has_apps() {
        out.push(json!({
            "uri": "homestead://docs/guide",
            "name": "Building guide",
            "mimeType": "text/markdown",
            "description": "How to build a Homestead app: the loop, rules, patterns and a checklist"
        }));
        out.push(json!({
            "uri": "homestead://docs/reference",
            "name": "App reference",
            "mimeType": "text/markdown",
            "description": "Manifest, handlers, page SDK, sharing and the API"
        }));
        for (app, path, _) in crate::examples::EXAMPLES {
            out.push(json!({
                "uri": format!("homestead://examples/{app}/{path}"),
                "name": format!("{app}/{path}"),
                "mimeType": mime_for(path)
            }));
        }
    }
    let has_schema_read = require_scope(who, "schema:read").is_ok();
    if let Ok(colls) = hub.store.collections_for_edition(hub.edition()) {
        for c in colls {
            if has_schema_read || who.can(Access::Read, &c.name) {
                out.push(json!({
                    "uri": format!("homebase://collections/{}", c.name),
                    "name": c.name,
                    "mimeType": "application/json",
                    "description": if c.description.is_empty() {
                        format!("Live collection schema & change notifications for {}", c.name)
                    } else {
                        c.description
                    }
                }));
            }
        }
    }
    if let Some(shared) = hub.shared_arc() {
        let hb = crate::library::HomebaseHandle { hub: shared };
        for ext in hub.extensions.mcp_extensions_snapshot() {
            out.extend(ext.resources(&hb, who));
        }
    }
    out
}

fn resource_templates() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "homebase://collections/{collection}",
            "name": "Collection",
            "mimeType": "application/json",
            "description": "Collection schema and real-time change notifications for visible records in {collection}"
        }),
        json!({
            "uriTemplate": "homebase://records/{collection}/{id}",
            "name": "Record",
            "mimeType": "application/json",
            "description": "Live record snapshot (Permissions v2 redacted for agents) and update notifications"
        }),
        json!({
            "uriTemplate": "homebase://operations/{id}",
            "name": "Operation",
            "mimeType": "application/json",
            "description": "Live AEP-151 Operation / proposal status and completion notifications"
        }),
    ]
}

fn validate_subscribe_uri(hub: &Hub, who: &Principal, uri: &str) -> Result<String> {
    let parsed = McpResourceUri::parse(uri).ok_or_else(|| {
        Error::invalid(format!(
            "unsupported subscription URI \"{uri}\"; expected homebase://collections/{{collection}}, homebase://records/{{collection}}/{{id}}, or homebase://operations/{{id}}"
        ))
    })?;
    match &parsed {
        McpResourceUri::Collection(coll) | McpResourceUri::Record(coll, _) => {
            if coll != "people" {
                hub.store.collection(coll)?;
            }
            if let Principal::App { scopes, .. } = who {
                if !app_allows_record_verb(scopes, coll, RecordVerb::Read) {
                    return Err(Error::PermissionDenied(format!(
                        "read access is not granted for `{coll}`"
                    )));
                }
            }
        }
        McpResourceUri::Operation(op_id) => {
            hub.store.get_operation(who, &format!("operations/{op_id}"))?;
        }
    }
    Ok(parsed.canonical())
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

fn read_static_resource(uri: &str) -> Option<(&'static str, &'static str)> {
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

fn read_resource_dynamic(
    hub: &Hub,
    who: &Principal,
    uri: &str,
) -> std::result::Result<(String, String), String> {
    if let Some(shared) = hub.shared_arc() {
        let hb = crate::library::HomebaseHandle { hub: shared };
        for ext in hub.extensions.mcp_extensions_snapshot() {
            if let Some(res) = ext.read_resource(&hb, who, uri) {
                return res;
            }
        }
    }
    if hub.has_apps() {
        if let Some((mime, text)) = read_static_resource(uri) {
            return Ok((mime.to_string(), text.to_string()));
        }
    }
    let Some(parsed) = McpResourceUri::parse(uri) else {
        return Err(format!("no resource {uri}"));
    };
    match parsed {
        McpResourceUri::Collection(coll) => {
            let has_schema_read = require_scope(who, "schema:read").is_ok();
            if !has_schema_read && !who.can(Access::Read, &coll) {
                return Err(format!("no resource {uri}"));
            }
            let spec = hub
                .store
                .collection(&coll)
                .map_err(|_| format!("no resource {uri}"))?;
            let text = serde_json::to_string_pretty(&spec)
                .map_err(|e| format!("failed to serialize collection: {e}"))?;
            Ok(("application/json".into(), text))
        }
        McpResourceUri::Record(coll, id) => {
            let rec = hub
                .store
                .get(&coll, &id)
                .map_err(|_| format!("no resource {uri}"))?;
            if rec.delete_time.is_some() {
                return Err(format!("no resource {uri}"));
            }
            let actor = hub
                .store
                .actor_context(who)
                .map_err(|e| e.to_string())?
                .as_agent_channel();
            let raw = rec.to_json();
            let readable = hub
                .store
                .can_read_snapshot_with_actor(who, &actor, &coll, &coll, &raw)
                .map_err(|e| e.to_string())?;
            if !readable {
                return Err(format!("no resource {uri}"));
            }
            let mut out = if coll == "people" {
                ops::project_guest_person_snapshot(who, raw)
            } else {
                raw
            };
            hub.store
                .redact_snapshot_with_actor(&actor, &coll, &mut out)
                .map_err(|e| e.to_string())?;
            let text = serde_json::to_string_pretty(&out)
                .map_err(|e| format!("failed to serialize record: {e}"))?;
            Ok(("application/json".into(), text))
        }
        McpResourceUri::Operation(op_id) => {
            let op = hub
                .store
                .get_operation(who, &format!("operations/{op_id}"))
                .map_err(|_| format!("no resource {uri}"))?;
            let text = serde_json::to_string_pretty(&op)
                .map_err(|e| format!("failed to serialize operation: {e}"))?;
            Ok(("application/json".into(), text))
        }
    }
}

/// Prompts clients can offer as commands (in Claude Code,
/// `/mcp__homestead__build_app`).
fn prompts() -> Value {
    json!([
        {"name": "build_app", "title": "Build a Homestead app",
         "description": "Build and verify a new app for this Homestead in a sandbox",
         "arguments": [{"name": "idea", "description": "What the family wants, in their words", "required": true}]},
        {"name": "change_app", "title": "Change a Homestead app",
         "description": "Modify an installed app and verify it in a sandbox",
         "arguments": [
            {"name": "app", "description": "The app's id", "required": true},
            {"name": "change", "description": "What should be different", "required": true}]},
        {"name": "remix_app", "title": "Remix a Homestead or registry app",
         "description": "Clone an installed or registry app and customize it for your family",
         "arguments": [
            {"name": "source_app", "description": "The installed or registry app id to remix", "required": true},
            {"name": "idea", "description": "How you want to customize or reshape it", "required": true}]},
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
    Some(json!({
        "description": prompts().as_array()?.iter().find(|p| p["name"] == name)?["description"],
        "messages": [{"role": "user", "content": {"type": "text", "text": text}}],
    }))
}

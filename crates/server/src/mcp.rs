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

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use homestead_core::access::{app_allows_record_verb, RecordVerb};
use homestead_core::{ids, Access, Error, ListParams, Principal, Resource, Result};
use serde_json::{json, Value};

use crate::auth::{raw_token, require};
use crate::sync::MpscEventStream;
use crate::{ops, AppState, Hub};

const PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

pub(crate) const HOMESTEAD_INSTRUCTIONS: &str = "This is a Homestead: an AI-native, AEP-compliant single-binary backend. \
Start with `describe_homestead` or `list_schemas` to inspect collections, your effective permissions (`read`, `propose`, `extend`, `write`), and exposed `action_*` custom actions. \
Use `search_records`, `list_records`, `get_record`, `read_blob`, and `list_links` to query data, and `create_record`, `update_record`, `delete_record`, `propose_changes`, or `action_*` tools to act on it. \
Mutating calls may return a pending AEP-151 Operation (`done: false`, with `metadata.proposal`) when human approval is required; active MCP sessions are automatically subscribed to `homestead://operations/{id}` for push completion updates, and `list_operations`, `get_operation`, and `cancel_operation` manage pending operations. \
Whenever a call is denied or gated for approval, call `explain_policy` (omit `actor` to inspect your own effective decision, redacted fields, and matched hooks).";

pub(crate) fn homestead_tools() -> Value {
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
        {"name": "describe_homestead",
         "description": "Describe this Homestead instance: registered collections, live OpenAPI URL, and your effective permissions.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "list_schemas",
         "description": "List all registered AEP collections and their field schemas.",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "create_schema",
         "description": "Register a new dynamic AEP collection schema (admin only). Optionally specify `parent` (e.g. `projects` or `users`) to create a nested subcollection.",
         "inputSchema": {"type": "object", "required": ["name", "fields"], "properties": {
            "name": {"type": "string", "description": "Lowercase AEP-122 collection name or parent-qualified key, e.g. recipes, work-items, or projects/tasks"},
            "parent": {"type": "string", "description": "Optional parent collection key, e.g. projects or users"},
            "type_name": {"type": "string", "description": "Singular resource name, e.g. recipe or work-item"},
            "id_prefix": {"type": "string", "description": "Optional 2-letter ID prefix, e.g. rp"},
            "description": {"type": "string"},
            "fields": {"type": "array", "description": "Field definitions ({ name, kind: string|enum|number|integer|bool|timestamp|money|reference|array|object, required?, description?, searchable?, default?, default_now?, immutable?, values?, collection?, of?, fields?, min_length?, max_length?, pattern?, minimum?, maximum?, exclusive_minimum?, exclusive_maximum?, multiple_of?, min_items?, max_items?, unique_items? }).", "items": {"type": "object"}},
            "policy": {"type": "object", "description": "Optional per-verb CEL access & proposal rules ({ read, create, update, delete })."}}}},
        {"name": "update_schema",
         "description": "Update an existing dynamic AEP collection's description, type_name, fields, or CEL policy (admin only).",
         "inputSchema": {"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string", "description": "Existing collection name (parent-qualified for nested collections, e.g. projects/tasks)"},
            "type_name": {"type": "string"},
            "id_prefix": {"type": "string"},
            "description": {"type": "string"},
            "fields": {"type": "array", "description": "Field definitions ({ name, kind: string|enum|number|integer|bool|timestamp|money|reference|array|object, required?, description?, searchable?, default?, default_now?, immutable?, values?, collection?, of?, fields?, min_length?, max_length?, pattern?, minimum?, maximum?, exclusive_minimum?, exclusive_maximum?, multiple_of?, min_items?, max_items?, unique_items? }).", "items": {"type": "object"}},
            "policy": {"type": ["object", "null"]}}}},
        {"name": "delete_schema",
         "description": "Delete a custom dynamic AEP collection (admin only). Refuses built-in 'users' or referenced collections; pass force: true to delete even with child collections or live records.",
         "inputSchema": {"type": "object", "required": ["name"], "properties": {
            "name": {"type": "string"},
            "force": {"type": "boolean"}}}},
        {"name": "search_records",
         "description": "Hybrid full-text (FTS5) + semantic search across all collections you have permission to read. Supports CEL filtering, mode selection, optional field projection, and recency boost.",
         "inputSchema": {"type": "object", "required": ["query"], "properties": {
            "query": {"type": "string"},
            "collection": {"type": "string", "description": "Optional comma-separated collection names."},
            "filter": {"type": "string", "description": "Optional AEP-160 CEL filter applied to matched records."},
            "mode": {"type": "string", "enum": ["auto", "hybrid", "fts", "semantic"]},
            "fields": {"type": "array", "items": {"type": "string"}, "description": "Optional field names to project onto each hit for compact responses."},
            "recency_boost": {"type": "boolean", "description": "When true, applies a mild recency tie-breaker favoring newer records."},
            "limit": {"type": "integer"}}}},
        {"name": "list_records",
         "description": "List records in a collection (including nested collections like `projects/tasks`) with optional `parent` (concrete path or `-` wildcard like `projects/-`), AEP-160 CEL filter, search, ordering, field projection, reference expand, and cursor pagination.",
         "inputSchema": {"type": "object", "required": ["collection"], "properties": {
            "collection": {"type": "string"},
            "parent": {"type": "string", "description": "Optional parent resource path for nested collections (e.g. projects/pr1 or projects/- for wildcard)"},
            "filter": {"type": "string"},
            "search": {"type": "string", "description": "Optional keyword/hybrid search query within this collection."},
            "search_mode": {"type": "string", "enum": ["auto", "hybrid", "fts", "semantic"]},
            "order_by": {"type": "string"},
            "fields": {"type": "array", "items": {"type": "string"}, "description": "Optional field names to return per record (always includes path, id, etag)."},
            "expand": {"type": "string", "description": "Optional comma-separated reference fields or links:<rel> to side-load into included."},
            "max_page_size": {"type": "integer"},
            "page_token": {"type": "string"}}}},
        {"name": "get_record",
         "description": "Fetch a single record by canonical AEP-122 path (e.g. projects/pr1 or projects/pr1/tasks/tk1) along with its cross-collection links.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"}}}},
        {"name": "batch_get",
         "description": "Fetch up to 100 records in one call by canonical AEP-122 paths, enforcing Permissions v2 visibility and field redaction on each record.",
         "inputSchema": {"type": "object", "required": ["paths"], "properties": {
            "paths": {"type": "array", "items": {"type": "string"}, "maxItems": 100}}}},
        {"name": "list_revisions",
         "description": "List AEP-162 revision history for a readable record path (redacted per your permissions).",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"},
            "limit": {"type": "integer"}}}},
        {"name": "list_blobs",
         "description": "List content-addressed file blobs visible to you (requires blobs:read).",
         "inputSchema": {"type": "object", "properties": {
            "max_page_size": {"type": "integer"}}}},
        {"name": "read_blob",
         "description": "Read a content-addressed file blob (requires blobs:read).",
         "inputSchema": {"type": "object", "required": ["blob"], "properties": {
            "blob": {"type": "string"},
            "max_chars": {"type": "integer"}}}},
        {"name": "inspect_blob",
         "description": "Extract OCR/PDF/plain text and page count from a blob using Homestead's built-in preprocessor (requires blobs:read).",
         "inputSchema": {"type": "object", "required": ["blob"], "properties": {
            "blob": {"type": "string"},
            "force": {"type": "boolean"}}}},
        {"name": "upload_blob",
         "description": "Upload a content-addressed file blob from UTF-8 text or base64 bytes (requires blobs:write).",
         "inputSchema": {"type": "object", "required": ["content_type"], "properties": {
            "content_type": {"type": "string", "description": "MIME type, e.g. text/markdown, application/json, image/png"},
            "text": {"type": "string", "description": "UTF-8 text payload (mutually exclusive with content_base64)"},
            "content_base64": {"type": "string", "description": "Base64-encoded binary payload (mutually exclusive with text)"},
            "owner": {"type": "string", "description": "Optional owner (defaults to household)"}}}},
        {"name": "list_links",
         "description": "List typed cross-collection links touching a record path.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"},
            "rel": {"type": "string"},
            "direction": {"type": "string", "enum": ["both", "from", "to"]}}}},
        {"name": "create_link",
         "description": "Create a typed cross-collection link between two records (returns the link or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["from_path", "relation", "to_path"], "properties": {
            "from_path": {"type": "string"},
            "relation": {"type": "string"},
            "to_path": {"type": "string"}}}},
        {"name": "delete_link",
         "description": "Delete a typed cross-collection link between two records (returns deleted status or an AEP-151 Operation if human approval is required).",
         "inputSchema": {"type": "object", "required": ["from_path", "relation", "to_path"], "properties": {
            "from_path": {"type": "string"},
            "relation": {"type": "string"},
            "to_path": {"type": "string"}}}},
        {"name": "create_record",
         "description": "Create a record in a collection (returns the record or an AEP-151 Operation if human approval is required). Pass `parent` for nested collections, or `dry_run: true` to preview policy/hook evaluation without mutating.",
         "inputSchema": {"type": "object", "required": ["collection", "body"], "properties": {
            "collection": {"type": "string"},
            "parent": {"type": "string", "description": "Required for nested collections: parent resource path, e.g. projects/pr1"},
            "id": {"type": "string"},
            "body": {"type": "object"},
            "dry_run": {"type": "boolean", "description": "When true, simulates policy and matched before-hooks without writing or staging a proposal."}}}},
        {"name": "update_record",
         "description": "Update a record via RFC 7396 JSON Merge Patch (returns the record or an AEP-151 Operation if human approval is required). Pass `dry_run: true` to preview policy/hook evaluation without mutating.",
         "inputSchema": {"type": "object", "required": ["path", "patch"], "properties": {
            "path": {"type": "string"},
            "patch": {"type": "object"},
            "if_match": {"type": "string"},
            "dry_run": {"type": "boolean", "description": "When true, simulates policy and matched before-hooks without writing or staging a proposal."}}}},
        {"name": "delete_record",
         "description": "Soft-delete a record (returns the record or an AEP-151 Operation if human approval is required). Pass force: true to cascade-delete live child records, or `dry_run: true` to preview policy/hook evaluation.",
         "inputSchema": {"type": "object", "required": ["path"], "properties": {
            "path": {"type": "string"},
            "if_match": {"type": "string"},
            "force": {"type": "boolean"},
            "dry_run": {"type": "boolean", "description": "When true, simulates policy and matched before-hooks without deleting or staging a proposal."}}}},
        {"name": "undelete_record",
         "description": "Restore a soft-deleted record by canonical path (returns the restored record or an AEP-151 Operation if human approval is required).",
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
        {"name": "revise_proposal",
         "description": "Revise a pending or needs_revision Proposal with updated changes after reviewer feedback, returning it to pending review.",
         "inputSchema": {"type": "object", "required": ["proposal_id", "changes"], "properties": {
            "proposal_id": {"type": "string", "description": "Proposal ID or canonical path (e.g. proposals/pr123)"},
            "changes": {"type": "array", "items": {"type": "object"}},
            "title": {"type": "string"},
            "reason": {"type": "string"},
            "note": {"type": "string", "description": "Summary of what changed in this revision"}}}},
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
            "path": {"type": "string", "description": "Grant path or id, e.g. grants/gr123"}}}}
    ]);
    let extra = json!([
        {"name": "explain_policy",
         "description": "Dry-run policy simulator returning effective decision, redacted_fields, matched_hooks, sql_pushdown, and rule trace. Omit `actor` (or pass \"self\") to explain your own permissions; simulating other actors requires admin.",
         "inputSchema": {"type": "object", "required": ["verb", "resource"], "properties": {
            "actor": {"type": "string", "description": "Optional actor path (e.g. users/sam or apps/claude). Omit or pass \"self\" to explain your own permissions."},
            "verb": {"type": "string", "enum": ["read", "create", "update", "extend", "delete"]},
            "resource": {"type": "string", "description": "Record path (notes/n1) or collection (notes)"},
            "input": {"type": "object"}}}},
        {"name": "attenuate_token",
         "description": "Mint a strictly narrower, short-lived child token from your current token for delegating work to a subagent (cannot widen scopes, extend TTL, or relax CEL constraints).",
         "inputSchema": {"type": "object", "properties": {
            "scopes": {"type": "array", "items": {"type": "string"}, "description": "Subset/narrowed scopes, e.g. [\"expenses:read\", \"expenses:propose\"]"},
            "ttl_seconds": {"type": "integer", "description": "Short lifetime in seconds (capped at parent expiry / 24h)"},
            "expire_time": {"type": "string", "description": "Optional RFC 3339 expiration timestamp"},
            "cel_constraint": {"type": "string", "description": "Optional CEL narrowing expression AND-ed with parent constraint"}}}},
        {"name": "ai_generate",
         "description": "Invoke Homestead's brokered local-first AI service (enforcing local_only privacy locks, daily quotas, and structured JSON output; pass blobs by path for local vision extraction). Requires ai:use (plus ai:vision and blobs:read when passing blobs).",
         "inputSchema": {"type": "object", "required": ["prompt"], "properties": {
            "prompt": {"type": "string"},
            "system": {"type": "string"},
            "tier": {"type": "string", "enum": ["fast", "smart", "vision"]},
            "schema": {"type": "object", "description": "Optional JSON Schema for validated structured output returned in `data`."},
            "blobs": {"type": "array", "items": {"type": "string"}, "description": "Optional blob paths (blobs/{id}) for vision extraction."},
            "max_tokens": {"type": "integer"}}}},
        {"name": "list_blueprints",
         "description": "List installed declarative `homestead.yaml` blueprints (requires schema:read/propose/write or admin).",
         "inputSchema": {"type": "object", "properties": {}}},
        {"name": "plan_blueprint",
         "description": "Dry-run plan a declarative `homestead.yaml` manifest (YAML string or JSON object) to inspect planned creates/updates, drift conflicts, and security warnings without mutating anything.",
         "inputSchema": {"type": "object", "required": ["manifest"], "properties": {
            "manifest": {"description": "Manifest YAML string or JSON object (api_version: homestead/v1)"},
            "options": {"type": "object", "description": "Optional PlanOptions ({ adopt, force_conflicts, allow_breaking, allow_security_changes, prune, force_delete_data, reset_seed })"}}}},
        {"name": "propose_blueprint",
         "description": "Validate, dry-run plan, and submit a declarative `homestead.yaml` blueprint apply as a Proposal awaiting human superuser approval in the Review Inbox. Returns a pending AEP-151 Operation.",
         "inputSchema": {"type": "object", "required": ["manifest"], "properties": {
            "title": {"type": "string"},
            "reason": {"type": "string"},
            "manifest": {"description": "Manifest YAML string or JSON object (api_version: homestead/v1)"},
            "options": {"type": "object"}}}}
    ]);
    if let (Some(items), Some(more)) = (list.as_array_mut(), extra.as_array()) {
        items.extend(more.iter().cloned());
    }
    if let Some(items) = list.as_array_mut() {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let is_read_only = matches!(
                name,
                "describe_homestead"
                    | "list_schemas"
                    | "search_records"
                    | "list_records"
                    | "get_record"
                    | "batch_get"
                    | "list_revisions"
                    | "list_blobs"
                    | "read_blob"
                    | "inspect_blob"
                    | "list_links"
                    | "list_operations"
                    | "get_operation"
                    | "list_groups"
                    | "list_grants"
                    | "explain_policy"
                    | "ai_generate"
                    | "list_blueprints"
                    | "plan_blueprint"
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

fn app_has_any_mutation_scope(scopes: &[String]) -> bool {
    scopes.iter().any(|s| {
        if let Some((target, level)) = s.split_once(':') {
            !matches!(target, "schema" | "blobs" | "ai" | "proposals" | "grants")
                && matches!(level, "write" | "propose" | "extend")
        } else {
            false
        }
    })
}

fn app_can_propose_anything(scopes: &[String]) -> bool {
    scopes.iter().any(|s| {
        if let Some((target, level)) = s.split_once(':') {
            !matches!(target, "ai" | "proposals" | "grants")
                && matches!(level, "write" | "propose" | "extend")
        } else {
            false
        }
    })
}

fn filter_builtin_tools_for_principal(hub: &Hub, who: &Principal, mut tools: Value) -> Value {
    let can_mutate_schema = !hub.store.evaluate_schema_policy(who, true).is_deny();
    let can_read_blueprints = who.is_superuser()
        || who.has_exact_scope("schema:read")
        || who.has_exact_scope("schema:propose")
        || who.has_exact_scope("schema:write");
    let can_read_blobs = who.can(Access::Read, "blobs");
    let can_write_blobs = who.can(Access::Write, "blobs");
    let can_use_ai = who.has_exact_scope("ai:use");
    let can_manage_grants = match who {
        Principal::Superuser { .. } | Principal::User { .. } => true,
        Principal::App { scopes, .. } => scopes.iter().any(|s| s == "grants:manage" || s == "*:write"),
        Principal::Anonymous => false,
    };
    let can_mutate_records = match who {
        Principal::Superuser { .. } | Principal::User { .. } => true,
        Principal::App { scopes, .. } => app_has_any_mutation_scope(scopes),
        Principal::Anonymous => false,
    };
    let can_propose = match who {
        Principal::Superuser { .. } | Principal::User { .. } => true,
        Principal::App { scopes, .. } => can_mutate_schema || app_can_propose_anything(scopes),
        Principal::Anonymous => false,
    };

    if let Some(arr) = tools.as_array_mut() {
        arr.retain(|item| {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            match name {
                "create_schema" | "update_schema" | "delete_schema" | "propose_blueprint" => {
                    can_mutate_schema
                }
                "list_blueprints" | "plan_blueprint" => can_read_blueprints,
                "list_blobs" | "read_blob" | "inspect_blob" => can_read_blobs,
                "upload_blob" => can_write_blobs,
                "ai_generate" => can_use_ai,
                "create_grant" | "revoke_grant" => can_manage_grants,
                "create_record" | "update_record" | "delete_record" | "undelete_record"
                | "create_link" | "delete_link" => can_mutate_records,
                "propose_changes" | "revise_proposal" => can_propose,
                _ => true,
            }
        });
    }
    tools
}

fn action_visible_to_principal(
    who: &Principal,
    actor: &homestead_core::ActorContext,
    scope: homestead_core::ActionScope,
    collection: Option<&str>,
    allow_cel: &str,
) -> bool {
    if who.is_superuser() || actor.is_superuser {
        return true;
    }
    if scope == homestead_core::ActionScope::Record {
        if let Some(coll) = collection {
            if !who.can(Access::Read, coll) {
                return false;
            }
        }
    }
    // If allow_cel doesn't depend on a specific record or input payload, evaluate it statically.
    let dynamic_dep = allow_cel.contains("record.") || allow_cel.contains("input.");
    if !dynamic_dep {
        let empty_input = json!({});
        let eval_ctx = homestead_core::policy::PolicyEvalContext {
            actor,
            record: None,
            next: None,
            input: Some(&empty_input),
            changed_fields: &[],
            ref_resolver: None,
            grant_checker: None,
        };
        if let Ok(allowed) = homestead_core::policy::eval_policy_condition(allow_cel, &eval_ctx) {
            return allowed;
        }
    }
    true
}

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

    /// Returns a snapshot of all live (non-expired) MCP sessions for the admin Agent Activity view.
    pub(crate) fn snapshot(&self) -> Vec<McpSessionSnapshot> {
        let mut map = self.inner.lock().expect("mcp_sessions lock");
        Self::prune_locked(&mut map);
        let now = Instant::now();
        let mut out: Vec<McpSessionSnapshot> = map
            .iter()
            .map(|(id, s)| McpSessionSnapshot {
                session_id: id.clone(),
                principal: s.principal_path.clone(),
                subscription_count: s.subscriptions.len(),
                subscriptions: {
                    let mut v: Vec<String> = s.subscriptions.iter().cloned().collect();
                    v.sort();
                    v
                },
                idle_seconds: now.duration_since(s.last_active).as_secs(),
            })
            .collect();
        out.sort_by_key(|s| s.idle_seconds);
        out
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct McpSessionSnapshot {
    pub session_id: String,
    pub principal: String,
    pub subscription_count: usize,
    pub subscriptions: Vec<String>,
    pub idle_seconds: u64,
}

/// `GET /v1/mcp/sessions` — Admin-only snapshot of live MCP sessions and subscriptions.
pub async fn list_sessions(
    State(hub): State<AppState>,
    crate::auth::Auth(who): crate::auth::Auth,
) -> crate::ApiResult {
    if !who.is_admin() {
        return Err(crate::ApiError(Error::PermissionDenied(
            "only administrators can inspect live MCP sessions".into(),
        )));
    }
    crate::ok_json(json!({ "results": hub.mcp_sessions.snapshot() }))
}

/// Live data/operation URIs addressable via `resources/read`, `resources/subscribe`,
/// and `notifications/resources/updated`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum McpResourceUri {
    Collection(String),
    Record { collection: String, path: String },
    Operation(String),
}

impl McpResourceUri {
    fn parse(raw: &str) -> Option<Self> {
        let rest = raw.strip_prefix("homestead://")?;
        if rest.contains("..") || rest.contains('\\') {
            return None;
        }
        if let Some(coll) = rest.strip_prefix("collections/") {
            if coll.is_empty() || coll.starts_with('/') || coll.ends_with('/') {
                return None;
            }
            if !homestead_core::schema::is_valid_collection_ref(coll) {
                return None;
            }
            return Some(Self::Collection(coll.to_string()));
        }
        if let Some(rec) = rest.strip_prefix("records/") {
            let parsed = homestead_core::paths::parse_resource_path(rec).ok()?;
            return Some(Self::Record {
                collection: parsed.collection.clone(),
                path: parsed.full_path(),
            });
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
            Self::Collection(c) => format!("homestead://collections/{c}"),
            Self::Record { path, .. } => format!("homestead://records/{path}"),
            Self::Operation(id) => format!("homestead://operations/{id}"),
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
///   - `notifications/resources/updated` for subscribed `homestead://collections/*`,
///     `homestead://records/*`, and `homestead://operations/*` (including auto-subscribed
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
    if hub.store.agent_mode().unwrap_or_default() == homestead_core::AgentMode::Paused {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({
                "type": "about:blank",
                "title": "Agents paused",
                "status": 503,
                "detail": "all agent access is currently paused by an administrator"
            })),
        )
            .into_response();
    }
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
        let is_admin = matches!(who, Principal::Superuser { .. });
        if !is_admin && who.path() != op_actor {
            return Ok(out);
        }
        let uri = format!("homestead://operations/{}", row.id);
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

    if row.collection == "proposals" {
        return Ok(out);
    }

    let Some(set) = subs else {
        return Ok(out);
    };
    let record_path = if row.path.is_empty() {
        format!("{}/{}", row.collection, row.id)
    } else {
        row.path.clone()
    };
    let record_uri = format!("homestead://records/{record_path}");
    let coll_uri = format!("homestead://collections/{}", row.collection);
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
            let before = hub.store.snapshot_at_path_before(
                &record_path,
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
    if hub.store.agent_mode().unwrap_or_default() == homestead_core::AgentMode::Paused {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({
                "type": "about:blank",
                "title": "Agents paused",
                "status": 503,
                "detail": "all agent access is currently paused by an administrator"
            })),
        )
            .into_response();
    }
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
            let exts = hub.extensions.mcp_extensions_snapshot();
            let mut server_info = json!({
                "name": "homestead",
                "title": "Homestead",
                "version": env!("CARGO_PKG_VERSION")
            });
            let mut instructions = HOMESTEAD_INSTRUCTIONS.to_string();
            for ext in &exts {
                if let Some(info) = ext.server_info_override() {
                    server_info = info;
                }
                if let Some(ovr) = ext.instructions_override() {
                    instructions = ovr.to_string();
                }
            }
            for ext in &exts {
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
                        "prompts": {"listChanged": true},
                    },
                    "serverInfo": server_info,
                    "instructions": instructions,
                }),
            )
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => {
            let mut tools_list = filter_builtin_tools_for_principal(&hub, &who, homestead_tools());
            let actor = hub
                .store
                .actor_context(&who)
                .ok()
                .map(|a| a.as_agent_channel());
            if let Some(arr) = tools_list.as_array_mut() {
                if let Ok(actions) = hub.store.list_mcp_actions() {
                    for action in actions {
                        if let Some(ref a) = actor {
                            if !action_visible_to_principal(
                                &who,
                                a,
                                action.scope,
                                action.collection.as_deref(),
                                &action.allow_cel,
                            ) {
                                continue;
                            }
                        }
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
                    if let Some(ref a) = actor {
                        if !action_visible_to_principal(
                            &who,
                            a,
                            local.spec.scope,
                            local.spec.collection.as_deref(),
                            &local.spec.allow_cel,
                        ) {
                            continue;
                        }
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
                let hb = crate::library::HomesteadHandle { hub: hub.clone() };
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
        "prompts/list" => {
            let hb = crate::library::HomesteadHandle { hub: hub.clone() };
            let mut all_prompts: Vec<Value> = hub
                .store
                .list_mcp_prompts()
                .unwrap_or_default()
                .into_iter()
                .map(|p| {
                    json!({
                        "name": p.name,
                        "description": p.description,
                        "arguments": p.arguments,
                    })
                })
                .collect();
            for ext in hub.extensions.mcp_extensions_snapshot() {
                all_prompts.extend(ext.prompts(&hb, &who));
            }
            rpc_ok(id, json!({"prompts": all_prompts}))
        }
        "prompts/get" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            if let Ok(prompt) = hub.store.get_mcp_prompt(name) {
                match homestead_core::render_mcp_prompt(&prompt, &args) {
                    Ok(rendered) => rpc_ok(id, rendered),
                    Err(e) => rpc_err(id, -32602, &e.to_string()),
                }
            } else {
                let hb = crate::library::HomesteadHandle { hub: hub.clone() };
                let found = hub
                    .extensions
                    .mcp_extensions_snapshot()
                    .into_iter()
                    .find_map(|ext| ext.get_prompt(&hb, &who, name, &args));
                match found {
                    Some(p) => rpc_ok(id, p),
                    None => rpc_err(id, -32602, &format!("no prompt {name}")),
                }
            }
        }
        "tools/call" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let raw_tok = raw_token(&headers);
            let result = call_tool(&hub, &who, raw_tok, &name, &args).await;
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
                                    format!("homestead://operations/{op_id}"),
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

pub fn require_scope(who: &Principal, scope: &str) -> Result<()> {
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

pub(crate) async fn call_tool(
    hub: &Arc<Hub>,
    who: &Principal,
    raw_tok: Option<&str>,
    name: &str,
    args: &Value,
) -> Result<Value> {
    match name {
        "describe_homestead" => {
            let collections = hub.collections()?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let permissions: Vec<Value> = collections
                .iter()
                .map(|c| {
                    let access =
                        homestead_core::access::effective_collection_access_level(who, &c.name);
                    let can_propose = matches!(access, "propose" | "write");
                    let policy_summary = c.policy.as_ref().map(|p| {
                        let mut proposal_verbs: Vec<&str> = Vec::new();
                        if p.create.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some() {
                            proposal_verbs.push("create");
                        }
                        if p.update.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some() {
                            proposal_verbs.push("update");
                        }
                        if p.delete.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some() {
                            proposal_verbs.push("delete");
                        }
                        let mut field_policies: Vec<String> = p.fields.keys().cloned().collect();
                        field_policies.sort();
                        json!({
                            "default_posture": p.default_posture,
                            "proposal_verbs": proposal_verbs,
                            "field_policies": field_policies,
                        })
                    });
                    let has_proposal_rules = access == "propose"
                        || c.policy.as_ref().is_some_and(|p| {
                            p.create.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some()
                                || p.update.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some()
                                || p.delete.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some()
                                || p.fields.values().any(|f| f.require_proposal.is_some())
                        });
                    json!({
                        "collection": c.name,
                        "access": access,
                        "can_read": who.can(Access::Read, &c.name),
                        "can_propose": can_propose,
                        "can_write": who.can(Access::Write, &c.name),
                        "has_proposal_rules": has_proposal_rules,
                        "policy_summary": policy_summary,
                    })
                })
                .collect();

            let mut actions: Vec<Value> = Vec::new();
            if let Ok(db_actions) = hub.store.list_mcp_actions() {
                for a in db_actions {
                    if !action_visible_to_principal(
                        who,
                        &actor,
                        a.scope,
                        a.collection.as_deref(),
                        &a.allow_cel,
                    ) {
                        continue;
                    }
                    actions.push(json!({
                        "tool": crate::actions_api::mcp_tool_name_for_action(&a),
                        "path": a.path,
                        "name": a.name,
                        "scope": a.scope.as_str(),
                        "collection": a.collection,
                        "execution_mode": a.execution_mode.as_str(),
                        "description": a.description,
                        "may_require_proposal": a.require_proposal_cel.is_some(),
                    }));
                }
            }
            for local in hub.extensions.local_actions_snapshot() {
                if !local.spec.expose_mcp
                    || !action_visible_to_principal(
                        who,
                        &actor,
                        local.spec.scope,
                        local.spec.collection.as_deref(),
                        &local.spec.allow_cel,
                    )
                {
                    continue;
                }
                actions.push(json!({
                    "tool": local.spec.mcp_tool_name(),
                    "path": format!("actions/{}", local.spec.id),
                    "name": local.spec.name,
                    "scope": local.spec.scope.as_str(),
                    "collection": local.spec.collection,
                    "execution_mode": "sync",
                    "description": local.spec.description,
                    "may_require_proposal": local.spec.require_proposal_cel.is_some(),
                }));
            }

            let ai = if who.has_exact_scope("ai:use") {
                crate::ai::AiService::capabilities_for_hub(hub, who)
                    .ok()
                    .and_then(|c| serde_json::to_value(c).ok())
            } else {
                None
            };

            Ok(json!({
                "edition": hub.edition_name(),
                "name": hub.store.setting("homestead_name")?,
                "openapi_url": format!("{}/v1/openapi.json", hub.origin()),
                "typescript_url": format!("{}/v1/types:typescript", hub.origin()),
                "collections": collections,
                "permissions": permissions,
                "actions": actions,
                "ai": ai,
                "can_read_blobs": who.can(Access::Read, "blobs"),
                "you": who.path(),
                "actor": {
                    "path": actor.path,
                    "principal": actor.principal,
                    "is_agent": actor.is_agent,
                    "groups": actor.groups,
                    "scopes": actor.scopes,
                },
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
                    hub.extensions.notify_schema_observers(hub);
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
                            approvers: Vec::new(),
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
                    hub.extensions.notify_schema_observers(hub);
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
                            approvers: Vec::new(),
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
                    hub.extensions.notify_schema_observers(hub);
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
                            approvers: Vec::new(),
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
                "collections": hub.collections()?,
            }))
        }
        "search_records" => {
            let query = s(args, "query")?.to_string();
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
            let filter = args
                .get("filter")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string);
            let mode = crate::search::SearchMode::parse(args.get("mode").and_then(Value::as_str))?;
            let fields: Option<Vec<String>> = args
                .get("fields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty());
            let recency_boost = args
                .get("recency_boost")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n as usize)
                .unwrap_or(homestead_core::search::DEFAULT_SEARCH_LIMIT);
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let hub_bg = Arc::clone(hub);
            let who_bg = who.clone();
            let req = crate::search::SearchRequest {
                query,
                collections,
                filter,
                mode,
                limit,
                fields,
                recency_boost,
            };
            let resp = tokio::task::spawn_blocking(move || {
                crate::search::execute_search(&hub_bg, &who_bg, Some(&actor), req)
            })
            .await
            .map_err(|e| Error::Internal(format!("search task failed: {e}")))??;
            serde_json::to_value(resp).map_err(|e| Error::Internal(e.to_string()))
        }
        "get_record" => {
            let path = s(args, "path")?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let res = ops::visible_by_path_with_actor(hub, who, Some(&actor), path, Access::Read)?;
            let links = ops::link_list_with_actor(hub, who, Some(&actor), path, None, Some("both"))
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
            let meta = hub.store.blob(id)?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            if !hub
                .store
                .authorize_blob_with_actor(who, Some(&actor), &meta, Access::Read)?
            {
                return Err(Error::NotFound(format!("blobs/{id} not found")));
            }
            let (meta, bytes) = hub.store.read_blob(id)?;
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
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let links =
                ops::link_list_with_actor(hub, who, Some(&actor), path, rel, direction)?;
            Ok(json!({ "results": links }))
        }
        "create_record" => {
            let collection = s(args, "collection")?;
            let parent = args
                .get("parent")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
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
            if args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                let target = if parent.is_empty() {
                    collection.to_string()
                } else {
                    format!("{parent}/{}", homestead_core::paths::collection_segment(collection))
                };
                let res = hub.store.explain_policy_for_actor(
                    who,
                    &actor,
                    "create",
                    &target,
                    Some(&body),
                )?;
                let mut val =
                    serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))?;
                crate::permissions::attach_matched_hooks(hub, "create", &target, &mut val)
                    .map_err(|e| e.0)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("dry_run".into(), Value::Bool(true));
                }
                return Ok(val);
            }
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
            match ops::create_in_parent_or_propose(
                hub,
                who,
                Some(&actor),
                collection,
                parent,
                id,
                body,
            )
            .await?
            {
                crate::proposals::MutationOutcome::Immediate(res) => Ok(res.to_json()),
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "update_record" => {
            let path = s(args, "path")?;
            let parsed = homestead_core::paths::parse_resource_path(path)?;
            let collection = parsed.collection.as_str();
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
            if args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                let full = parsed.full_path();
                let res = hub.store.explain_policy_for_actor(
                    who,
                    &actor,
                    "update",
                    &full,
                    Some(&patch),
                )?;
                let mut val =
                    serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))?;
                crate::permissions::attach_matched_hooks(hub, "update", &full, &mut val)
                    .map_err(|e| e.0)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("dry_run".into(), Value::Bool(true));
                }
                return Ok(val);
            }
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
            match ops::update_by_path_or_propose(
                hub,
                who,
                Some(&actor),
                &parsed.full_path(),
                patch,
                if_match,
            )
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
            let parsed = homestead_core::paths::parse_resource_path(path)?;
            let collection = parsed.collection.as_str();
            let if_match = args
                .get("if_match")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            if args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                let full = parsed.full_path();
                let res = hub.store.explain_policy_for_actor(
                    who,
                    &actor,
                    "delete",
                    &full,
                    None,
                )?;
                let mut val =
                    serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))?;
                crate::permissions::attach_matched_hooks(hub, "delete", &full, &mut val)
                    .map_err(|e| e.0)?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("dry_run".into(), Value::Bool(true));
                }
                return Ok(val);
            }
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
            match ops::delete_by_path_or_propose(
                hub,
                who,
                Some(&actor),
                &parsed.full_path(),
                if_match,
                force,
            )
            .await?
            {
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
            let approvers: Vec<String> = args
                .get("approvers")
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
            if hub.store.agent_mode()? == homestead_core::AgentMode::ReadOnly {
                return Err(Error::PermissionDenied(
                    "global agent guardrails are set to read_only".into(),
                ));
            }
            let (prop, op) = hub.store.create_proposal(
                who,
                &actor,
                homestead_core::CreateProposalInput {
                    title,
                    reason,
                    policy_reason: String::new(),
                    derived_from,
                    changes,
                    approvers,
                    unwrap_single: false,
                },
            )?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.create", &prop.path);
            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
        }
        "revise_proposal" => {
            let proposal_id = args
                .get("proposal_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| Error::invalid("proposal_id is required"))?;
            let changes_val = args
                .get("changes")
                .cloned()
                .ok_or_else(|| Error::invalid("changes is required"))?;
            let changes: Vec<homestead_core::ProposalChange> = serde_json::from_value(changes_val)
                .map_err(|e| Error::invalid(format!("changes aren't valid: {e}")))?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            if hub.store.agent_mode()? == homestead_core::AgentMode::ReadOnly {
                return Err(Error::PermissionDenied(
                    "global agent guardrails are set to read_only".into(),
                ));
            }
            let (prop, op) = hub.store.revise_proposal(
                who,
                &actor,
                proposal_id,
                homestead_core::ReviseProposalInput {
                    changes,
                    title: args.get("title").and_then(Value::as_str).map(str::to_string),
                    reason: args
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    note: args.get("note").and_then(Value::as_str).map(str::to_string),
                },
            )?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.revise", &prop.path);
            Ok(json!({ "proposal": prop, "operation": op }))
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
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let collection = s(args, "collection")?;
            let parent_query = match args
                .get("parent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                Some(raw_parent) => {
                    let leaf = homestead_core::paths::collection_segment(collection);
                    let synthetic = format!("{raw_parent}/{leaf}");
                    let parsed = homestead_core::paths::parse_collection_path(&synthetic, true)?;
                    if parsed.collection != collection {
                        return Err(Error::invalid(format!(
                            "parent \"{raw_parent}\" does not match collection \"{collection}\""
                        )));
                    }
                    Some(parsed.to_parent_query())
                }
                None => None,
            };
            let search_mode = args
                .get("search_mode")
                .and_then(Value::as_str)
                .map(str::to_string);
            if search_mode.is_some() {
                crate::search::SearchMode::parse(search_mode.as_deref())?;
            }
            let expand_specs = match args.get("expand").and_then(Value::as_str) {
                Some(raw) if !raw.trim().is_empty() => crate::expand::parse_expand_str(raw)?,
                _ => Vec::new(),
            };
            let proj_fields: Option<Vec<String>> = args
                .get("fields")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|v| !v.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty());
            let page = ops::list_with_actor(
                hub,
                who,
                Some(&actor),
                collection,
                ListParams {
                    parent: parent_query,
                    filter: args
                        .get("filter")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    search: args
                        .get("search")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    search_mode,
                    order_by: args
                        .get("order_by")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    max_page_size: args.get("max_page_size").and_then(Value::as_i64),
                    page_token: args
                        .get("page_token")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    ..Default::default()
                },
            )?;
            let full_json: Vec<Value> = page.results.iter().map(Resource::to_json).collect();
            let results_json: Vec<Value> = match proj_fields.as_deref() {
                Some(fields) => page
                    .results
                    .iter()
                    .map(|r| {
                        let mut m = homestead_core::search::project_record_fields(r, fields);
                        m.entry("path".to_string()).or_insert_with(|| r.path().into());
                        m.entry("id".to_string()).or_insert_with(|| r.id.clone().into());
                        m.entry("etag".to_string()).or_insert_with(|| r.etag().into());
                        Value::Object(m)
                    })
                    .collect(),
                None => full_json.clone(),
            };
            let mut body = json!({
                "results": results_json,
                "next_page_token": page.next_page_token,
            });
            if !expand_specs.is_empty() {
                let expanded = crate::expand::resolve(hub, who, &full_json, &expand_specs, None);
                crate::expand::attach_to_envelope(&mut body, expanded);
            }
            Ok(body)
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
            let requested_actor = args
                .get("actor")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let verb = s(args, "verb")?.to_string();
            let resource = s(args, "resource")?.to_string();
            let input = args.get("input").cloned();
            let caller_actor = hub.store.actor_context(who)?.as_agent_channel();
            let res = if homestead_core::access::is_self_explain(who, &caller_actor, requested_actor)
            {
                hub.store.explain_policy_for_actor(
                    who,
                    &caller_actor,
                    &verb,
                    &resource,
                    input.as_ref(),
                )?
            } else {
                who.require_admin()?;
                let req = homestead_core::ExplainPolicyInput {
                    actor: requested_actor.to_string(),
                    verb: verb.clone(),
                    resource: resource.clone(),
                    input,
                };
                hub.store.explain_policy(&req)?
            };
            let mut val =
                serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))?;
            crate::permissions::attach_matched_hooks(hub, &verb, &resource, &mut val)
                .map_err(|e| e.0)?;
            Ok(val)
        }
        "batch_get" => {
            let paths: Vec<String> = args
                .get("paths")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::invalid("paths must be an array of canonical record paths"))?
                .iter()
                .filter_map(Value::as_str)
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            if paths.len() > 100 {
                return Err(Error::invalid("batch_get accepts at most 100 paths"));
            }
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let mut results = Vec::new();
            let mut missing = Vec::new();
            for p in paths {
                let Ok(parsed) = homestead_core::paths::parse_resource_path(&p) else {
                    missing.push(p);
                    continue;
                };
                let full = parsed.full_path();
                match hub.store.get_by_path(&full) {
                    Ok(rec) if rec.delete_time.is_none() => {
                        let raw = rec.to_json();
                        let readable = hub
                            .store
                            .can_read_snapshot_with_actor(
                                who,
                                &actor,
                                &parsed.collection,
                                &parsed.collection,
                                &raw,
                            )
                            .unwrap_or(false);
                        if !readable {
                            missing.push(full);
                            continue;
                        }
                        let mut out = raw;
                        hub.store.redact_snapshot_with_actor(
                            &actor,
                            &parsed.collection,
                            &mut out,
                        )?;
                        results.push(out);
                    }
                    _ => missing.push(full),
                }
            }
            Ok(json!({ "results": results, "missing": missing }))
        }
        "list_revisions" => {
            let path = s(args, "path")?;
            let parsed = homestead_core::paths::parse_resource_path(path)?;
            let full = parsed.full_path();
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let rec = hub.store.get_by_path(&full)?;
            let raw = rec.to_json();
            let readable = hub.store.can_read_snapshot_with_actor(
                who,
                &actor,
                &parsed.collection,
                &parsed.collection,
                &raw,
            )?;
            if !readable {
                return Err(Error::NotFound(format!("{full} not found")));
            }
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 200) as usize)
                .unwrap_or(50);
            let revs = hub.store.revisions_by_path(&full)?;
            let mut out = Vec::new();
            for mut rev in revs.into_iter().take(limit) {
                let _ = hub.store.redact_snapshot_with_actor(
                    &actor,
                    &parsed.collection,
                    &mut rev.snapshot,
                );
                out.push(serde_json::to_value(rev).map_err(|e| Error::Internal(e.to_string()))?);
            }
            Ok(json!({ "path": full, "results": out }))
        }
        "list_blobs" => {
            if !who.can(Access::Read, "blobs") {
                return Err(Error::PermissionDenied(
                    "this token lacks blobs:read scope".into(),
                ));
            }
            let limit = args
                .get("max_page_size")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 200) as i64)
                .unwrap_or(100);
            let blobs = hub.store.visible_blobs(who, limit)?;
            Ok(json!({ "results": blobs }))
        }
        "inspect_blob" => {
            if !who.can(Access::Read, "blobs") {
                return Err(Error::PermissionDenied(
                    "this token lacks blobs:read scope".into(),
                ));
            }
            let raw_blob = s(args, "blob")?;
            let blob_id = raw_blob.strip_prefix("blobs/").unwrap_or(raw_blob);
            if crate::blobs::visible_blob(hub, who, blob_id).is_none() {
                return Err(Error::NotFound(format!("blobs/{blob_id} not found")));
            }
            let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
            let derived = crate::preprocess::inspect_blob(&hub.store, blob_id, force)?;
            serde_json::to_value(derived).map_err(|e| Error::Internal(e.to_string()))
        }
        "upload_blob" => {
            let content_type = s(args, "content_type")?;
            let owner = args
                .get("owner")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("household");
            if !hub.store.authorize_blob_upload(who, owner)? {
                return Err(Error::PermissionDenied(format!(
                    "{} can't upload files (requires blobs:write)",
                    who.path()
                )));
            }
            let text = args.get("text").and_then(Value::as_str);
            let b64 = args.get("content_base64").and_then(Value::as_str);
            let bytes: Vec<u8> = match (text, b64) {
                (Some(_), Some(_)) => {
                    return Err(Error::invalid(
                        "provide either `text` or `content_base64`, not both",
                    ))
                }
                (Some(t), None) => t.as_bytes().to_vec(),
                (None, Some(encoded)) => base64::engine::general_purpose::STANDARD
                    .decode(encoded.trim())
                    .map_err(|e| Error::invalid(format!("invalid content_base64: {e}")))?,
                (None, None) => {
                    return Err(Error::invalid(
                        "either `text` or `content_base64` is required",
                    ))
                }
            };
            let creator = who.acting_person().unwrap_or_else(|| who.path());
            let blob = hub.store.put_blob(&bytes, content_type, owner, &creator)?;
            serde_json::to_value(blob).map_err(|e| Error::Internal(e.to_string()))
        }
        "create_link" => {
            let from_path = s(args, "from_path")?;
            let relation = s(args, "relation")?;
            let to_path = s(args, "to_path")?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::link_create_or_propose(hub, who, Some(&actor), from_path, relation, to_path)?
            {
                crate::proposals::MutationOutcome::Immediate(link) => {
                    serde_json::to_value(link).map_err(|e| Error::Internal(e.to_string()))
                }
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "delete_link" => {
            let from_path = s(args, "from_path")?;
            let relation = s(args, "relation")?;
            let to_path = s(args, "to_path")?;
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::link_delete_or_propose(hub, who, Some(&actor), from_path, relation, to_path)?
            {
                crate::proposals::MutationOutcome::Immediate(deleted) => {
                    serde_json::to_value(deleted).map_err(|e| Error::Internal(e.to_string()))
                }
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "undelete_record" => {
            let path = s(args, "path")?;
            let parsed = homestead_core::paths::parse_resource_path(path)?;
            let if_match = args
                .get("if_match")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty());
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            match ops::undelete_by_path_or_propose(
                hub,
                who,
                Some(&actor),
                &parsed.full_path(),
                if_match,
            )? {
                crate::proposals::MutationOutcome::Immediate(res) => Ok(res.to_json()),
                crate::proposals::MutationOutcome::Pending(op) => {
                    serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
                }
            }
        }
        "attenuate_token" => {
            let parent_tok = raw_tok.ok_or_else(|| {
                Error::PermissionDenied("attenuate_token requires an authenticated bearer token".into())
            })?;
            let scopes: Option<Vec<String>> = match args.get("scopes") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|_| Error::invalid("scopes must be an array of strings"))?,
                ),
            };
            let ttl_seconds = args.get("ttl_seconds").and_then(Value::as_i64);
            let expire_time = args
                .get("expire_time")
                .and_then(Value::as_str)
                .map(str::to_string);
            let cel_constraint = args
                .get("cel_constraint")
                .and_then(Value::as_str)
                .map(str::to_string);
            let issued = hub.store.attenuate_token(
                parent_tok,
                who,
                homestead_core::IssueTokenOptions {
                    scopes,
                    ttl_seconds,
                    expire_time,
                    cel_constraint,
                },
            )?;
            serde_json::to_value(issued).map_err(|e| Error::Internal(e.to_string()))
        }
        "ai_generate" => {
            if !who.has_exact_scope("ai:use") {
                return Err(Error::PermissionDenied(
                    "caller lacks required \"ai:use\" scope".into(),
                ));
            }
            let prompt = s(args, "prompt")?.to_string();
            let system = args
                .get("system")
                .and_then(Value::as_str)
                .map(str::to_string);
            let tier = args.get("tier").and_then(Value::as_str).map(str::to_string);
            let schema = args.get("schema").cloned();
            let blobs: Vec<String> = args
                .get("blobs")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let max_tokens = args
                .get("max_tokens")
                .and_then(Value::as_u64)
                .map(|n| n as u32);
            let req = crate::ai::AiRequest {
                prompt,
                system,
                tier,
                schema,
                blobs,
                max_tokens,
                stream: false,
                ..Default::default()
            };
            let hub_clone = hub.clone();
            let who_clone = who.clone();
            let ai_res = tokio::task::spawn_blocking(move || {
                let ctx = crate::ai::AiContext::for_principal(&who_clone, false);
                let prepared = crate::ai::AiService::prepare_for_hub(&hub_clone, &ctx, &req)?;
                prepared.execute(&hub_clone.store, None, None)
            })
            .await
            .map_err(|e| Error::Internal(format!("ai task join error: {e}")))?
            .map_err(|e| match e {
                crate::ai::AiError::PermissionDenied(m)
                | crate::ai::AiError::LocalOnlyBlocked(m) => Error::PermissionDenied(m),
                crate::ai::AiError::InvalidRequest(m) => Error::invalid(m),
                crate::ai::AiError::QuotaExceeded(m) | crate::ai::AiError::PerRunCapExceeded(m) => {
                    Error::ResourceExhausted(m)
                }
                other => Error::Internal(other.to_string()),
            })?;
            serde_json::to_value(ai_res).map_err(|e| Error::Internal(e.to_string()))
        }
        "list_blueprints" => {
            if !(who.is_superuser()
                || who.has_exact_scope("schema:read")
                || who.has_exact_scope("schema:propose")
                || who.has_exact_scope("schema:write"))
            {
                return Err(Error::PermissionDenied(
                    "list_blueprints requires superuser or schema:read/propose/write scope".into(),
                ));
            }
            let blueprints = hub.store.list_blueprints()?;
            Ok(json!({ "results": blueprints }))
        }
        "plan_blueprint" => {
            if !(who.is_superuser()
                || who.has_exact_scope("schema:read")
                || who.has_exact_scope("schema:propose")
                || who.has_exact_scope("schema:write"))
            {
                return Err(Error::PermissionDenied(
                    "plan_blueprint requires superuser or schema:read/propose/write scope".into(),
                ));
            }
            let manifest_val = args
                .get("manifest")
                .ok_or_else(|| Error::invalid("manifest is required"))?;
            let parsed = match manifest_val {
                Value::String(s) => homestead_core::parse_manifest(s)?,
                Value::Object(_) => {
                    let text = serde_json::to_string(manifest_val)
                        .map_err(|e| Error::invalid(format!("invalid manifest object: {e}")))?;
                    homestead_core::parse_manifest(&text)?
                }
                _ => {
                    return Err(Error::invalid(
                        "`manifest` must be a YAML/JSON string or JSON object",
                    ))
                }
            };
            let opts: homestead_core::PlanOptions = match args.get("options") {
                None | Some(Value::Null) => homestead_core::PlanOptions::default(),
                Some(v) => serde_json::from_value(v.clone())
                    .map_err(|e| Error::invalid(format!("invalid options: {e}")))?,
            };
            let plan = hub.store.plan_blueprint(&parsed, &opts)?;
            serde_json::to_value(plan).map_err(|e| Error::Internal(e.to_string()))
        }
        "propose_blueprint" => {
            let manifest_val = args
                .get("manifest")
                .cloned()
                .ok_or_else(|| Error::invalid("manifest is required"))?;
            let opts: Option<homestead_core::PlanOptions> = match args.get("options") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|e| Error::invalid(format!("invalid options: {e}")))?,
                ),
            };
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
            let actor = hub.store.actor_context(who)?.as_agent_channel();
            let (_prop, op) = hub.store.create_proposal(
                who,
                &actor,
                homestead_core::CreateProposalInput {
                    title,
                    reason,
                    policy_reason: "blueprint changes require human superuser approval".into(),
                    derived_from: Vec::new(),
                    changes: vec![homestead_core::ProposalChange::BlueprintApply {
                        manifest: manifest_val,
                        options: opts,
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )?;
            serde_json::to_value(op).map_err(|e| Error::Internal(e.to_string()))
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
            let hb = crate::library::HomesteadHandle { hub: hub.clone() };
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

/// Lists every collection readable by `who` as a live `homestead://collections/{name}`
/// resource plus any resources contributed by registered [`McpExtension`]s.
fn list_resources(hub: &Hub, who: &Principal) -> Vec<Value> {
    let mut out = Vec::new();
    let has_schema_read = require_scope(who, "schema:read").is_ok();
    if let Ok(colls) = hub.collections() {
        for c in colls {
            if has_schema_read || who.can(Access::Read, &c.name) {
                out.push(json!({
                    "uri": format!("homestead://collections/{}", c.name),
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
        let hb = crate::library::HomesteadHandle { hub: shared };
        for ext in hub.extensions.mcp_extensions_snapshot() {
            out.extend(ext.resources(&hb, who));
        }
    }
    out
}

fn resource_templates() -> Vec<Value> {
    vec![
        json!({
            "uriTemplate": "homestead://collections/{collection}",
            "name": "Collection",
            "mimeType": "application/json",
            "description": "Collection schema and real-time change notifications for visible records in {collection}"
        }),
        json!({
            "uriTemplate": "homestead://records/{collection}/{id}",
            "name": "Record",
            "mimeType": "application/json",
            "description": "Live record snapshot (Permissions v2 redacted for agents) and update notifications"
        }),
        json!({
            "uriTemplate": "homestead://operations/{id}",
            "name": "Operation",
            "mimeType": "application/json",
            "description": "Live AEP-151 Operation / proposal status and completion notifications"
        }),
    ]
}

fn validate_subscribe_uri(hub: &Hub, who: &Principal, uri: &str) -> Result<String> {
    let parsed = McpResourceUri::parse(uri).ok_or_else(|| {
        Error::invalid(format!(
            "unsupported subscription URI \"{uri}\"; expected homestead://collections/{{collection}}, homestead://records/{{collection}}/{{id}}, or homestead://operations/{{id}}"
        ))
    })?;
    match &parsed {
        McpResourceUri::Collection(coll) | McpResourceUri::Record { collection: coll, .. } => {
            hub.store.collection(coll)?;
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

fn read_resource_dynamic(
    hub: &Hub,
    who: &Principal,
    uri: &str,
) -> std::result::Result<(String, String), String> {
    if let Some(shared) = hub.shared_arc() {
        let hb = crate::library::HomesteadHandle { hub: shared };
        for ext in hub.extensions.mcp_extensions_snapshot() {
            if let Some(res) = ext.read_resource(&hb, who, uri) {
                return res;
            }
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
        McpResourceUri::Record { collection: coll, path } => {
            let rec = hub
                .store
                .get_by_path(&path)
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
            let mut out = raw;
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

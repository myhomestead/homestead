//! Live AEP-compliant OpenAPI 3.1 generator (`GET /v1/openapi.json`).
//!
//! Synthesizes an OpenAPI document directly from the live SQLite `collections`
//! table with `x-aep-resource` annotations so multi-language SDK generators,
//! `aepcli`, and AI agents can discover every dynamic collection uniformly.

use std::collections::HashSet;

use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use homestead_core::{Action, ActionScope, Collection, ExecutionMode, Field, Hook, Kind, Principal};
use serde_json::{json, Map, Number, Value};

use crate::{oauth, ApiResult, AppState};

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

fn collection_path_regex(collection: &str) -> String {
    let segs: Vec<String> = collection
        .split('/')
        .map(|seg| format!("{seg}/[a-z][a-z0-9-]*"))
        .collect();
    format!("^{}$", segs.join("/"))
}

fn attach_numeric_constraints(
    obj: &mut Map<String, Value>,
    minimum: Option<&Number>,
    maximum: Option<&Number>,
    exclusive_minimum: Option<&Number>,
    exclusive_maximum: Option<&Number>,
    multiple_of: Option<&Number>,
) {
    if let Some(v) = minimum {
        obj.insert("minimum".into(), Value::Number(v.clone()));
    }
    if let Some(v) = maximum {
        obj.insert("maximum".into(), Value::Number(v.clone()));
    }
    if let Some(v) = exclusive_minimum {
        obj.insert("exclusiveMinimum".into(), Value::Number(v.clone()));
    }
    if let Some(v) = exclusive_maximum {
        obj.insert("exclusiveMaximum".into(), Value::Number(v.clone()));
    }
    if let Some(v) = multiple_of {
        obj.insert("multipleOf".into(), Value::Number(v.clone()));
    }
}

fn schema_for_field(f: &Field, for_input: bool) -> Value {
    let mut prop = schema_for_kind(&f.kind, for_input);
    if let Some(obj) = prop.as_object_mut() {
        if !f.description.trim().is_empty() {
            obj.insert("description".into(), json!(f.description.trim()));
        }
        if let Some(def) = &f.default {
            obj.insert("default".into(), def.clone());
        }
        if f.default_now {
            obj.insert("x-homestead-default-now".into(), Value::Bool(true));
        }
        if f.immutable {
            obj.insert("x-homestead-immutable".into(), Value::Bool(true));
        }
    }
    prop
}

fn schema_for_kind(kind: &Kind, for_input: bool) -> Value {
    match kind {
        Kind::String {
            min_length,
            max_length,
            pattern,
        } => {
            let mut obj = Map::new();
            obj.insert("type".into(), json!("string"));
            if let Some(min) = min_length {
                obj.insert("minLength".into(), json!(min));
            }
            if let Some(max) = max_length {
                obj.insert("maxLength".into(), json!(max));
            }
            if let Some(pat) = pattern {
                obj.insert("pattern".into(), json!(pat));
            }
            Value::Object(obj)
        }
        Kind::Enum { values } => json!({
            "type": "string",
            "enum": values,
        }),
        Kind::Number {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        } => {
            let mut obj = Map::new();
            obj.insert("type".into(), json!("number"));
            attach_numeric_constraints(
                &mut obj,
                minimum.as_ref(),
                maximum.as_ref(),
                exclusive_minimum.as_ref(),
                exclusive_maximum.as_ref(),
                multiple_of.as_ref(),
            );
            Value::Object(obj)
        }
        Kind::Integer {
            minimum,
            maximum,
            exclusive_minimum,
            exclusive_maximum,
            multiple_of,
        } => {
            let mut obj = Map::new();
            obj.insert("type".into(), json!("integer"));
            attach_numeric_constraints(
                &mut obj,
                minimum.as_ref(),
                maximum.as_ref(),
                exclusive_minimum.as_ref(),
                exclusive_maximum.as_ref(),
                multiple_of.as_ref(),
            );
            Value::Object(obj)
        }
        Kind::Bool => json!({ "type": "boolean" }),
        Kind::Timestamp => json!({
            "type": "string",
            "format": "date-time",
        }),
        Kind::Money => json!({ "$ref": "#/components/schemas/Money" }),
        Kind::Reference { collection } => json!({
            "type": "string",
            "pattern": collection_path_regex(collection),
            "x-aep-resource-reference": {
                "type": format!("homestead.local/{collection}"),
            }
        }),
        Kind::Array {
            of,
            min_items,
            max_items,
            unique_items,
        } => {
            let mut obj = Map::new();
            obj.insert("type".into(), json!("array"));
            obj.insert("items".into(), schema_for_kind(of, for_input));
            if let Some(min) = min_items {
                obj.insert("minItems".into(), json!(min));
            }
            if let Some(max) = max_items {
                obj.insert("maxItems".into(), json!(max));
            }
            if *unique_items {
                obj.insert("uniqueItems".into(), Value::Bool(true));
            }
            Value::Object(obj)
        }
        Kind::Object { fields } => {
            let mut props = Map::new();
            let mut required = Vec::new();
            for f in fields {
                props.insert(f.name.clone(), schema_for_field(f, for_input));
                if f.required && (!for_input || (f.default.is_none() && !f.default_now)) {
                    required.push(Value::String(f.name.clone()));
                }
            }
            let mut obj = json!({
                "type": "object",
                "properties": props,
            });
            if !required.is_empty() {
                obj["required"] = Value::Array(required);
            }
            obj
        }
    }
}

fn problem_response(description: &str) -> Value {
    json!({
        "description": description,
        "content": {
            "application/problem+json": {
                "schema": { "$ref": "#/components/schemas/ProblemDetails" }
            }
        }
    })
}

fn accepted_operation_response() -> Value {
    json!({
        "description": "Staged as a Proposal awaiting human review (AEP-151 Long-Running Operation).",
        "headers": {
            "Location": { "schema": { "type": "string" } }
        },
        "content": {
            "application/json": {
                "schema": { "$ref": "#/components/schemas/Operation" }
            }
        }
    })
}

/// Builds a live AEP-compliant OpenAPI 3.1 JSON document for `collections`.
pub fn build_openapi(homestead_name: &str, server_url: &str, collections: &[Collection]) -> Value {
    build_openapi_with_automation(homestead_name, server_url, collections, &[], &[])
}

/// Builds a live AEP-compliant OpenAPI 3.1 JSON document including attached lifecycle hooks
/// (`x-homestead-hooks`) and Custom Action endpoints.
pub fn build_openapi_with_automation(
    homestead_name: &str,
    server_url: &str,
    collections: &[Collection],
    hooks: &[Hook],
    actions: &[Action],
) -> Value {
    let mut schemas = Map::new();
    let mut paths = Map::new();

    schemas.insert(
        "ProblemDetails".into(),
        json!({
            "type": "object",
            "description": "RFC 9457 Problem Details error response.",
            "properties": {
                "type": { "type": "string" },
                "title": { "type": "string" },
                "status": { "type": "integer" },
                "detail": { "type": "string" },
                "code": { "type": "string" }
            },
            "required": ["title", "status"]
        }),
    );

    schemas.insert(
        "Money".into(),
        json!({
            "type": "object",
            "properties": {
                "amount": { "type": "number" },
                "currency_code": { "type": "string", "example": "USD" }
            },
            "required": ["amount", "currency_code"]
        }),
    );

    schemas.insert(
        "Blob".into(),
        json!({
            "type": "object",
            "x-aep-resource": {
                "type": "homestead.local/blob",
                "singular": "blob",
                "plural": "blobs",
                "patterns": ["blobs/{blob_id}"]
            },
            "properties": {
                "path": { "type": "string", "readOnly": true },
                "id": { "type": "string", "readOnly": true },
                "sha256": { "type": "string", "readOnly": true },
                "size_bytes": { "type": "integer", "readOnly": true },
                "content_type": { "type": "string" },
                "owner": { "type": "string" },
                "create_time": { "type": "string", "format": "date-time", "readOnly": true }
            },
            "required": ["path", "id", "sha256", "size_bytes", "content_type", "owner", "create_time"]
        }),
    );

    schemas.insert(
        "Revision".into(),
        json!({
            "type": "object",
            "properties": {
                "revision": { "type": "integer" },
                "update_time": { "type": "string", "format": "date-time" },
                "actor": { "type": "string" },
                "record": { "type": "object" }
            },
            "required": ["revision", "update_time", "actor", "record"]
        }),
    );

    schemas.insert(
        "SearchHit".into(),
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "collection": { "type": "string" },
                "id": { "type": "string" },
                "owner": { "type": "string" },
                "title": { "type": "string" },
                "snippet": { "type": "string" },
                "rank": { "type": "number" },
                "score": { "type": "number" },
                "match_source": { "type": "string", "enum": ["fts", "semantic", "hybrid"] },
                "update_time": { "type": "string", "format": "date-time" },
                "fields": { "type": "object" }
            },
            "required": ["path", "collection"]
        }),
    );

    schemas.insert(
        "Link".into(),
        json!({
            "type": "object",
            "properties": {
                "from_path": { "type": "string" },
                "relation": { "type": "string" },
                "to_path": { "type": "string" }
            },
            "required": ["from_path", "relation", "to_path"]
        }),
    );

    schemas.insert(
        "VerbPolicy".into(),
        json!({
            "type": "object",
            "description": "Per-verb CEL access, explicit deny, and proposal rules for a collection.",
            "properties": {
                "allow": {
                    "type": "string",
                    "description": "CEL predicate that must evaluate to true for the request to proceed."
                },
                "deny": {
                    "type": "string",
                    "description": "CEL explicit forbid predicate; always wins over allow and allow grants."
                },
                "require_proposal": {
                    "type": "string",
                    "description": "CEL predicate that routes matching mutations to the proposal workflow (invalid on read)."
                }
            }
        }),
    );

    schemas.insert(
        "FieldPolicy".into(),
        json!({
            "type": "object",
            "description": "Per-field CEL read redaction, write guard, and proposal rules.",
            "properties": {
                "read": {
                    "type": "string",
                    "description": "CEL predicate controlling whether this field is visible or redacted."
                },
                "write": {
                    "type": "string",
                    "description": "CEL predicate required to set or modify this field."
                },
                "require_proposal": {
                    "type": "string",
                    "description": "CEL predicate routing edits to this field into the proposal queue."
                }
            }
        }),
    );

    schemas.insert(
        "CollectionPolicy".into(),
        json!({
            "type": "object",
            "description": "Per-collection CEL access, field redaction, and proposal policy evaluated alongside principal scopes and grants.",
            "properties": {
                "default_posture": {
                    "type": "string",
                    "enum": ["owner_and_grants", "admin_only", "authenticated_read", "custom"],
                    "description": "Baseline allow expansion when a verb omits an explicit allow predicate."
                },
                "read": { "$ref": "#/components/schemas/VerbPolicy" },
                "create": { "$ref": "#/components/schemas/VerbPolicy" },
                "update": { "$ref": "#/components/schemas/VerbPolicy" },
                "delete": { "$ref": "#/components/schemas/VerbPolicy" },
                "fields": {
                    "type": "object",
                    "additionalProperties": { "$ref": "#/components/schemas/FieldPolicy" },
                    "description": "Field-level read/write/require_proposal policies keyed by field name."
                }
            }
        }),
    );

    schemas.insert(
        "FieldSchema".into(),
        json!({
            "type": "object",
            "description": "Typed field definition on a dynamic collection schema.",
            "properties": {
                "name": { "type": "string" },
                "kind": {
                    "type": "string",
                    "enum": ["string", "enum", "number", "integer", "bool", "timestamp", "money", "reference", "array", "object"]
                },
                "required": { "type": "boolean" },
                "description": { "type": "string" },
                "searchable": { "type": "boolean" },
                "default": { "description": "Static default value applied on create when omitted or null." },
                "default_now": { "type": "boolean", "description": "Stamp current RFC 3339 UTC timestamp on create (string/timestamp fields only)." },
                "immutable": { "type": "boolean", "description": "Reject changing or clearing the field on PATCH once set to a non-null value." },
                "values": { "type": "array", "items": { "type": "string" } },
                "collection": { "type": "string" },
                "of": { "type": "object" },
                "fields": { "type": "array", "items": { "$ref": "#/components/schemas/FieldSchema" } },
                "min_length": { "type": "integer", "minimum": 0 },
                "max_length": { "type": "integer", "minimum": 0 },
                "pattern": { "type": "string" },
                "minimum": { "type": "number" },
                "maximum": { "type": "number" },
                "exclusive_minimum": { "type": "number" },
                "exclusive_maximum": { "type": "number" },
                "multiple_of": { "type": "number", "exclusiveMinimum": 0 },
                "min_items": { "type": "integer", "minimum": 0 },
                "max_items": { "type": "integer", "minimum": 0 },
                "unique_items": { "type": "boolean" }
            },
            "required": ["name", "kind"]
        }),
    );

    schemas.insert(
        "Group".into(),
        json!({
            "type": "object",
            "x-aep-resource": {
                "type": "homestead.local/group",
                "singular": "group",
                "plural": "groups",
                "patterns": ["groups/{group_id}"]
            },
            "properties": {
                "path": { "type": "string", "readOnly": true },
                "id": { "type": "string" },
                "display_name": { "type": "string" },
                "description": { "type": "string" },
                "create_time": { "type": "string", "format": "date-time", "readOnly": true },
                "update_time": { "type": "string", "format": "date-time", "readOnly": true }
            },
            "required": ["path", "id", "display_name"]
        }),
    );

    schemas.insert(
        "GroupMember".into(),
        json!({
            "type": "object",
            "properties": {
                "group": { "type": "string" },
                "member": { "type": "string" },
                "role": { "type": "string", "enum": ["member", "manager"] },
                "expire_time": { "type": "string", "format": "date-time" },
                "create_time": { "type": "string", "format": "date-time", "readOnly": true }
            },
            "required": ["group", "member", "role"]
        }),
    );

    schemas.insert(
        "Grant".into(),
        json!({
            "type": "object",
            "x-aep-resource": {
                "type": "homestead.local/grant",
                "singular": "grant",
                "plural": "grants",
                "patterns": ["grants/{grant_id}"]
            },
            "properties": {
                "path": { "type": "string", "readOnly": true },
                "id": { "type": "string", "readOnly": true },
                "subject": { "type": "string" },
                "resource": { "type": "string" },
                "verbs": { "type": "array", "items": { "type": "string" } },
                "effect": { "type": "string", "enum": ["allow", "require_proposal", "deny"] },
                "fields": { "type": "array", "items": { "type": "string" } },
                "condition": { "type": "string" },
                "granted_by": { "type": "string", "readOnly": true },
                "expire_time": { "type": "string", "format": "date-time" },
                "create_time": { "type": "string", "format": "date-time", "readOnly": true }
            },
            "required": ["path", "id", "subject", "resource", "verbs", "effect"]
        }),
    );

    schemas.insert(
        "PolicyExplainResult".into(),
        json!({
            "type": "object",
            "properties": {
                "decision": { "type": "object" },
                "sql_pushdown": { "type": "boolean" },
                "redacted_fields": { "type": "array", "items": { "type": "string" } },
                "trace": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "layer": { "type": "string" },
                            "rule": { "type": "string" },
                            "result": { "type": "string" },
                            "field": { "type": "string" }
                        },
                        "required": ["layer", "rule", "result"]
                    }
                }
            },
            "required": ["decision", "sql_pushdown", "redacted_fields", "trace"]
        }),
    );

    schemas.insert(
        "Operation".into(),
        json!({
            "type": "object",
            "description": "AEP-151 Long-Running Operation tracking a pending or decided Proposal.",
            "x-aep-resource": {
                "type": "homestead.local/operation",
                "singular": "operation",
                "plural": "operations",
                "patterns": ["operations/{operation_id}"]
            },
            "properties": {
                "path": { "type": "string", "readOnly": true },
                "id": { "type": "string", "readOnly": true },
                "done": { "type": "boolean" },
                "metadata": { "type": "object" },
                "response": { "type": "object" },
                "error": { "$ref": "#/components/schemas/ProblemDetails" }
            },
            "required": ["path", "id", "done", "metadata"]
        }),
    );

    schemas.insert(
        "ProposalChange".into(),
        json!({
            "type": "object",
            "description": "One atomic mutation inside a Proposal (record_create, record_update, record_delete, record_undelete, link_create, link_delete, schema_create, schema_update, schema_delete, blob_delete).",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": [
                        "record_create",
                        "record_update",
                        "record_delete",
                        "record_undelete",
                        "link_create",
                        "link_delete",
                        "schema_create",
                        "schema_update",
                        "schema_delete",
                        "blob_delete"
                    ]
                }
            },
            "required": ["op"],
            "additionalProperties": true
        }),
    );

    schemas.insert(
        "Proposal".into(),
        json!({
            "type": "object",
            "description": "Human-in-the-loop Proposal staging 1..=100 atomic mutations.",
            "x-aep-resource": {
                "type": "homestead.local/proposal",
                "singular": "proposal",
                "plural": "proposals",
                "patterns": ["proposals/{proposal_id}"]
            },
            "properties": {
                "path": { "type": "string", "readOnly": true },
                "id": { "type": "string", "readOnly": true },
                "operation": { "type": "string", "readOnly": true },
                "operation_id": { "type": "string", "readOnly": true },
                "status": { "type": "string", "enum": ["pending", "approved", "rejected", "cancelled", "expired"] },
                "title": { "type": "string" },
                "reason": { "type": "string" },
                "policy_reason": { "type": "string" },
                "derived_from": { "type": "array", "items": { "type": "string" } },
                "changes": { "type": "array", "items": { "$ref": "#/components/schemas/ProposalChange" } },
                "proposed_by": { "type": "string" },
                "acting_person": { "type": "string" },
                "target_owner": { "type": "string" },
                "decided_by": { "type": "string" },
                "decision_note": { "type": "string" },
                "edited_by_approver": { "type": "boolean" },
                "create_time": { "type": "string", "format": "date-time" },
                "update_time": { "type": "string", "format": "date-time" },
                "expire_time": { "type": "string", "format": "date-time" }
            },
            "required": ["path", "id", "operation", "status", "changes", "proposed_by", "target_owner", "create_time", "update_time", "expire_time"]
        }),
    );

    let reserved = [
        "ProblemDetails",
        "Money",
        "Blob",
        "Revision",
        "SearchHit",
        "Link",
        "VerbPolicy",
        "CollectionPolicy",
        "Operation",
        "ProposalChange",
        "Proposal",
    ];
    let mut seen_names: HashSet<String> = reserved.iter().map(|s| (*s).to_string()).collect();

    let mut seen_op_ids: HashSet<String> = HashSet::new();
    let mut unique_op_id = |base: String| -> String {
        if seen_op_ids.insert(base.clone()) {
            return base;
        }
        let mut n = 2usize;
        loop {
            let cand = format!("{base}_{n}");
            if seen_op_ids.insert(cand.clone()) {
                return cand;
            }
            n += 1;
        }
    };

    for coll in collections {
        let singular = if coll.type_name.is_empty() {
            coll.segment().to_string()
        } else {
            coll.type_name.clone()
        };
        let mut schema_name = to_pascal_case(&singular);
        if seen_names.contains(&schema_name) && coll.parent.is_some() {
            let qualified = to_pascal_case(&coll.name);
            if !seen_names.contains(&qualified) {
                schema_name = qualified;
            }
        }
        if seen_names.contains(&schema_name) {
            schema_name.push_str("Record");
        }
        while seen_names.contains(&schema_name) {
            schema_name.push('_');
        }
        seen_names.insert(schema_name.clone());

        let input_schema_name = format!("{schema_name}Input");
        let id_param = if coll.parent.is_none() {
            "id".to_string()
        } else {
            format!("{}_id", singular.replace('-', "_"))
        };
        let ancestor_params = coll.aep_ancestor_params(collections);
        let aep_coll_pattern = coll.aep_collection_pattern(collections);
        let aep_pattern = coll.aep_pattern(collections);
        let openapi_item_pattern = format!("{aep_coll_pattern}/{{{id_param}}}");
        let has_children = collections
            .iter()
            .any(|c| c.parent.as_deref() == Some(coll.name.as_str()));
        let coll_op_slug = coll.name.replace(['/', '-'], "_");
        let singular_op_slug = if coll.parent.is_some() {
            format!(
                "{}_{}",
                coll.parent.as_deref().unwrap_or("").replace(['/', '-'], "_"),
                singular.replace('-', "_")
            )
        } else {
            singular.replace('-', "_")
        };

        let mut props = Map::new();
        props.insert(
            "path".into(),
            json!({
                "type": "string",
                "readOnly": true,
                "pattern": collection_path_regex(&coll.name),
            }),
        );
        if let Some(parent_key) = coll.parent.as_deref() {
            props.insert(
                "parent".into(),
                json!({
                    "type": "string",
                    "readOnly": true,
                    "pattern": collection_path_regex(parent_key),
                    "description": format!("Canonical parent resource path in `{parent_key}`.")
                }),
            );
        }
        props.insert("id".into(), json!({ "type": "string", "readOnly": true }));
        props.insert("owner".into(), json!({ "type": "string" }));
        props.insert(
            "create_time".into(),
            json!({ "type": "string", "format": "date-time", "readOnly": true }),
        );
        props.insert(
            "update_time".into(),
            json!({ "type": "string", "format": "date-time", "readOnly": true }),
        );
        props.insert(
            "delete_time".into(),
            json!({ "type": "string", "format": "date-time", "readOnly": true }),
        );
        props.insert("etag".into(), json!({ "type": "string", "readOnly": true }));
        props.insert(
            "ext".into(),
            json!({
                "type": "object",
                "additionalProperties": { "type": "object" },
                "description": "Per-app extension namespaces."
            }),
        );

        let mut required: Vec<Value> = ["path", "id", "owner", "create_time", "update_time", "etag"]
            .into_iter()
            .map(|s| Value::String(s.into()))
            .collect();
        if coll.parent.is_some() {
            required.insert(1, Value::String("parent".into()));
        }

        let mut input_props = Map::new();
        let mut input_required = Vec::new();
        input_props.insert("owner".into(), json!({ "type": "string" }));
        input_props.insert(
            "ext".into(),
            json!({
                "type": "object",
                "additionalProperties": { "type": "object" }
            }),
        );

        for f in &coll.fields {
            props.insert(f.name.clone(), schema_for_field(f, false));
            input_props.insert(f.name.clone(), schema_for_field(f, true));
            if f.required {
                required.push(Value::String(f.name.clone()));
                if f.default.is_none() && !f.default_now {
                    input_required.push(Value::String(f.name.clone()));
                }
            }
        }

        let mut aep_resource = json!({
            "type": format!("homestead.local/{singular}"),
            "singular": singular,
            "plural": coll.segment(),
            "patterns": [aep_pattern],
        });
        if let Some(parent_key) = coll.parent.as_deref() {
            let parent_singular = collections
                .iter()
                .find(|c| c.name == parent_key)
                .map(|c| {
                    if c.type_name.is_empty() {
                        c.segment().to_string()
                    } else {
                        c.type_name.clone()
                    }
                })
                .unwrap_or_else(|| {
                    if parent_key == "users" {
                        "user".to_string()
                    } else {
                        homestead_core::paths::collection_segment(parent_key).to_string()
                    }
                });
            aep_resource["parents"] = json!([format!("homestead.local/{parent_singular}")]);
        }

        let mut resource_schema = json!({
            "type": "object",
            "x-aep-resource": aep_resource,
            "properties": props,
            "required": required,
        });
        if !coll.description.trim().is_empty() {
            resource_schema["description"] = json!(coll.description.trim());
        }
        let coll_hooks: Vec<Value> = hooks
            .iter()
            .filter(|h| h.enabled && (h.collection == coll.name || h.collection == "*"))
            .map(|h| json!(h.summary()))
            .collect();
        if !coll_hooks.is_empty() {
            resource_schema["x-homestead-hooks"] = Value::Array(coll_hooks);
        }
        schemas.insert(schema_name.clone(), resource_schema);

        let mut input_schema = json!({
            "type": "object",
            "properties": input_props,
        });
        if !input_required.is_empty() {
            input_schema["required"] = Value::Array(input_required);
        }
        schemas.insert(input_schema_name.clone(), input_schema);

        let schema_ref = format!("#/components/schemas/{schema_name}");
        let input_ref = format!("#/components/schemas/{input_schema_name}");

        let make_ancestor_path_params = |allow_wildcard: bool| -> Vec<Value> {
            ancestor_params
                .iter()
                .map(|(seg, param)| {
                    if allow_wildcard {
                        json!({
                            "name": param,
                            "in": "path",
                            "required": true,
                            "description": format!("Parent `{seg}` resource ID, or `-` to match across all parents (AEP-159)."),
                            "schema": { "type": "string" }
                        })
                    } else {
                        json!({
                            "name": param,
                            "in": "path",
                            "required": true,
                            "description": format!("Parent `{seg}` resource ID."),
                            "schema": { "type": "string" }
                        })
                    }
                })
                .collect()
        };

        let mut list_params = make_ancestor_path_params(true);
        list_params.extend([
            json!({ "name": "max_page_size", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 1000 } }),
            json!({ "name": "page_token", "in": "query", "schema": { "type": "string" } }),
            json!({ "name": "filter", "in": "query", "description": "AEP-160 CEL filter expression.", "schema": { "type": "string" } }),
            json!({ "name": "order_by", "in": "query", "schema": { "type": "string" } }),
            json!({ "name": "show_deleted", "in": "query", "schema": { "type": "boolean" } }),
            json!({ "name": "expand", "in": "query", "description": "Comma-separated reference fields (including `parent`, depth <= 2) or `links:<relation>` / `links:*` to side-load into `included`.", "schema": { "type": "string" } }),
        ]);

        let mut create_params = make_ancestor_path_params(false);
        create_params.push(json!({
            "name": "id",
            "in": "query",
            "description": "Optional caller-chosen AEP-122 resource ID (AEP-133).",
            "schema": { "type": "string" }
        }));

        // Collection path: GET (List, AEP-132/158/159/160) & POST (Create, AEP-133)
        paths.insert(
            format!("/v1/{aep_coll_pattern}"),
            json!({
                "get": {
                    "operationId": unique_op_id(format!("list_{coll_op_slug}")),
                    "summary": format!("List {}", coll.name),
                    "tags": [coll.name],
                    "parameters": list_params,
                    "responses": {
                        "200": {
                            "description": format!("Page of {} records.", coll.name),
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "results": { "type": "array", "items": { "$ref": schema_ref } },
                                            "next_page_token": { "type": "string" },
                                            "included": { "type": "object", "additionalProperties": { "type": "object" } },
                                            "links": { "type": "object", "additionalProperties": { "type": "array", "items": { "$ref": "#/components/schemas/Link" } } }
                                        },
                                        "required": ["results"]
                                    }
                                }
                            }
                        },
                        "400": problem_response("Invalid filter or query parameter"),
                        "401": problem_response("Unauthenticated"),
                        "403": problem_response("Permission denied")
                    }
                },
                "post": {
                    "operationId": unique_op_id(format!("create_{singular_op_slug}")),
                    "summary": format!("Create {singular}"),
                    "tags": [coll.name],
                    "parameters": create_params,
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": { "$ref": input_ref }
                            }
                        }
                    },
                    "x-aep-long-running-operation": {
                        "response": { "$ref": schema_ref }
                    },
                    "responses": {
                        "200": {
                            "description": format!("Created {singular}."),
                            "headers": {
                                "ETag": { "schema": { "type": "string" } }
                            },
                            "content": {
                                "application/json": { "schema": { "$ref": schema_ref } }
                            }
                        },
                        "202": accepted_operation_response(),
                        "400": problem_response("Validation error"),
                        "409": problem_response("Resource ID already exists")
                    }
                }
            }),
        );

        // Batch Get (AEP-231): POST /v1/{collection_pattern}:batchGet
        let mut batch_params = make_ancestor_path_params(true);
        batch_params.push(json!({
            "name": "expand",
            "in": "query",
            "description": "Comma-separated reference fields (including `parent`, depth <= 2) or `links:<relation>` / `links:*` to side-load into `included`.",
            "schema": { "type": "string" }
        }));
        paths.insert(
            format!("/v1/{aep_coll_pattern}:batchGet"),
            json!({
                "post": {
                    "operationId": unique_op_id(format!("batch_get_{coll_op_slug}")),
                    "summary": format!("Batch get {}", coll.name),
                    "tags": [coll.name],
                    "parameters": batch_params,
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "paths": {
                                            "type": "array",
                                            "items": { "type": "string" },
                                            "maxItems": 100
                                        },
                                        "expand": {
                                            "oneOf": [
                                                { "type": "string" },
                                                { "type": "array", "items": { "type": "string" } }
                                            ]
                                        }
                                    },
                                    "required": ["paths"]
                                }
                            }
                        }
                    },
                    "responses": {
                        "200": {
                            "description": format!("Requested {} records in input order.", coll.name),
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "results": { "type": "array", "items": { "$ref": schema_ref } },
                                            "included": { "type": "object", "additionalProperties": { "type": "object" } },
                                            "links": { "type": "object", "additionalProperties": { "type": "array", "items": { "$ref": "#/components/schemas/Link" } } }
                                        },
                                        "required": ["results"]
                                    }
                                }
                            }
                        },
                        "400": problem_response("Invalid paths"),
                        "404": problem_response("One or more resources not found")
                    }
                }
            }),
        );

        let mut resource_path_params = make_ancestor_path_params(false);
        resource_path_params.push(json!({
            "name": id_param,
            "in": "path",
            "required": true,
            "schema": { "type": "string" }
        }));

        let mut delete_params = vec![json!({
            "name": "If-Match",
            "in": "header",
            "description": "Optional ETag precondition (AEP-154).",
            "schema": { "type": "string" }
        })];
        let mut delete_responses = json!({
            "200": {
                "description": format!("Soft-deleted {singular}."),
                "content": { "application/json": { "schema": { "$ref": schema_ref } } }
            },
            "202": accepted_operation_response(),
            "404": problem_response("Not found"),
            "412": problem_response("ETag precondition failed")
        });
        if has_children {
            delete_params.push(json!({
                "name": "force",
                "in": "query",
                "description": "If true, cascade soft-delete all live child records (AEP-135).",
                "schema": { "type": "boolean" }
            }));
            delete_responses["409"] =
                problem_response("Resource has live child records; retry with force=true");
        }

        // Single resource: GET (AEP-131), PATCH (AEP-134 + AEP-154), DELETE (AEP-135 + AEP-164)
        paths.insert(
            format!("/v1/{openapi_item_pattern}"),
            json!({
                "parameters": resource_path_params,
                "get": {
                    "operationId": unique_op_id(format!("get_{singular_op_slug}")),
                    "summary": format!("Get {singular}"),
                    "tags": [coll.name],
                    "responses": {
                        "200": {
                            "description": format!("The {singular} resource."),
                            "headers": { "ETag": { "schema": { "type": "string" } } },
                            "content": { "application/json": { "schema": { "$ref": schema_ref } } }
                        },
                        "404": problem_response("Not found")
                    }
                },
                "patch": {
                    "operationId": unique_op_id(format!("update_{singular_op_slug}")),
                    "summary": format!("Update {singular} (RFC 7396 JSON Merge Patch)"),
                    "tags": [coll.name],
                    "parameters": [
                        { "name": "If-Match", "in": "header", "description": "Optional ETag precondition (AEP-154).", "schema": { "type": "string" } }
                    ],
                    "requestBody": {
                        "required": true,
                        "content": {
                            "application/merge-patch+json": { "schema": { "$ref": input_ref } }
                        }
                    },
                    "x-aep-long-running-operation": {
                        "response": { "$ref": schema_ref }
                    },
                    "responses": {
                        "200": {
                            "description": format!("Updated {singular}."),
                            "headers": { "ETag": { "schema": { "type": "string" } } },
                            "content": { "application/json": { "schema": { "$ref": schema_ref } } }
                        },
                        "202": accepted_operation_response(),
                        "412": problem_response("ETag precondition failed")
                    }
                },
                "delete": {
                    "operationId": unique_op_id(format!("delete_{singular_op_slug}")),
                    "summary": format!("Soft-delete {singular} (AEP-164)"),
                    "tags": [coll.name],
                    "parameters": delete_params,
                    "x-aep-long-running-operation": {
                        "response": { "$ref": schema_ref }
                    },
                    "responses": delete_responses
                }
            }),
        );

        // Undelete (AEP-136 / AEP-164)
        paths.insert(
            format!("/v1/{openapi_item_pattern}:undelete"),
            json!({
                "parameters": resource_path_params,
                "post": {
                    "operationId": unique_op_id(format!("undelete_{singular_op_slug}")),
                    "summary": format!("Restore a soft-deleted {singular}"),
                    "tags": [coll.name],
                    "x-aep-long-running-operation": {
                        "response": { "$ref": schema_ref }
                    },
                    "responses": {
                        "200": {
                            "description": format!("Restored {singular}."),
                            "content": { "application/json": { "schema": { "$ref": schema_ref } } }
                        },
                        "202": accepted_operation_response(),
                        "404": problem_response("Not found")
                    }
                }
            }),
        );

        // Revisions (AEP-162)
        paths.insert(
            format!("/v1/{openapi_item_pattern}/revisions"),
            json!({
                "parameters": resource_path_params,
                "get": {
                    "operationId": unique_op_id(format!("list_{singular_op_slug}_revisions")),
                    "summary": format!("List revisions of {singular} (AEP-162)"),
                    "tags": [coll.name],
                    "responses": {
                        "200": {
                            "description": "Revision history.",
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {
                                            "results": { "type": "array", "items": { "$ref": "#/components/schemas/Revision" } }
                                        },
                                        "required": ["results"]
                                    }
                                }
                            }
                        }
                    }
                }
            }),
        );
    }

    // Core platform endpoints
    paths.insert(
        "/v1/search".into(),
        json!({
            "get": {
                "operationId": "search_records",
                "summary": "Hybrid full-text (FTS5) + semantic search across permitted collections",
                "tags": ["platform"],
                "parameters": [
                    { "name": "q", "in": "query", "required": true, "schema": { "type": "string" } },
                    { "name": "collection", "in": "query", "description": "Comma-separated collection names.", "schema": { "type": "string" } },
                    { "name": "filter", "in": "query", "description": "Optional AEP-160 CEL filter.", "schema": { "type": "string" } },
                    { "name": "mode", "in": "query", "description": "Search mode: auto, hybrid, fts, or semantic.", "schema": { "type": "string", "enum": ["auto", "hybrid", "fts", "semantic"] } },
                    { "name": "fields", "in": "query", "description": "Comma-separated field names to project onto each hit.", "schema": { "type": "string" } },
                    { "name": "recency_boost", "in": "query", "description": "Apply a mild recency tie-breaker favoring newer records.", "schema": { "type": "boolean" } },
                    { "name": "max_page_size", "in": "query", "schema": { "type": "integer" } }
                ],
                "responses": {
                    "200": {
                        "description": "Search hits.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/SearchHit" } },
                                        "mode_used": { "type": "string", "enum": ["fts", "hybrid", "semantic"] }
                                    },
                                    "required": ["results", "mode_used"]
                                }
                            }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/search:reindex".into(),
        json!({
            "post": {
                "operationId": "reindex_search",
                "summary": "Rebuild FTS5 index and refresh semantic embeddings (direct superusers only)",
                "tags": ["platform"],
                "requestBody": {
                    "required": false,
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "collection": { "type": "string" },
                                    "force": { "type": "boolean" }
                                }
                            }
                        }
                    }
                },
                "responses": {
                    "200": {
                        "description": "Reindex counts.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "fts_indexed": { "type": "integer" },
                                        "embeddings_indexed": { "type": "integer" },
                                        "embeddings_skipped": { "type": "integer" },
                                        "model_id": { "type": ["string", "null"] }
                                    },
                                    "required": ["fts_indexed", "embeddings_indexed", "embeddings_skipped"]
                                }
                            }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/changes".into(),
        json!({
            "get": {
                "operationId": "list_changes",
                "summary": "Incremental change feed with optional long-poll",
                "tags": ["platform"],
                "parameters": [
                    { "name": "since", "in": "query", "schema": { "type": "string" } },
                    { "name": "wait", "in": "query", "schema": { "type": "integer", "minimum": 0, "maximum": 30 } }
                ],
                "responses": {
                    "200": { "description": "Change events and next_cursor." }
                }
            }
        }),
    );

    paths.insert(
        "/v1/operations".into(),
        json!({
            "get": {
                "operationId": "list_operations",
                "summary": "List AEP-151 Long-Running Operations visible to the caller",
                "tags": ["operations"],
                "parameters": [
                    { "name": "done", "in": "query", "schema": { "type": "boolean" } },
                    { "name": "max_page_size", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 200 } }
                ],
                "responses": {
                    "200": {
                        "description": "Operations list.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Operation" } }
                                    },
                                    "required": ["results"]
                                }
                            }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/operations/{operation_id}".into(),
        json!({
            "parameters": [
                { "name": "operation_id", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "get": {
                "operationId": "get_operation",
                "summary": "Get an AEP-151 Operation",
                "tags": ["operations"],
                "responses": {
                    "200": {
                        "description": "Operation state.",
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Operation" } } }
                    },
                    "404": problem_response("Not found")
                }
            }
        }),
    );

    paths.insert(
        "/v1/operations/{operation_id}:cancel".into(),
        json!({
            "parameters": [
                { "name": "operation_id", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "post": {
                "operationId": "cancel_operation",
                "summary": "Cancel an in-progress Operation and its linked Proposal",
                "tags": ["operations"],
                "responses": {
                    "200": {
                        "description": "Cancelled operation.",
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Operation" } } }
                    },
                    "404": problem_response("Not found"),
                    "412": problem_response("Operation is already done")
                }
            }
        }),
    );

    paths.insert(
        "/v1/proposals".into(),
        json!({
            "get": {
                "operationId": "list_proposals",
                "summary": "List Proposals visible to the caller",
                "tags": ["proposals"],
                "parameters": [
                    { "name": "status", "in": "query", "schema": { "type": "string", "enum": ["pending", "needs_revision", "approved", "rejected", "cancelled", "expired"] } },
                    { "name": "can_decide", "in": "query", "description": "When true, return only proposals the caller currently has authority to approve or reject.", "schema": { "type": "boolean" } },
                    { "name": "max_page_size", "in": "query", "schema": { "type": "integer", "minimum": 1, "maximum": 200 } }
                ],
                "responses": {
                    "200": {
                        "description": "Proposals list.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Proposal" } }
                                    },
                                    "required": ["results"]
                                }
                            }
                        }
                    }
                }
            },
            "post": {
                "operationId": "create_proposal",
                "summary": "Submit an explicit multi-op atomic Proposal",
                "tags": ["proposals"],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "title": { "type": "string" },
                                    "reason": { "type": "string" },
                                    "derived_from": { "type": "array", "items": { "type": "string" } },
                                    "approvers": { "type": "array", "items": { "type": "string" }, "description": "Optional routing hints (users/{id}, groups/{id}, superusers/{id}) exposed as proposal.approvers in policy.approve CEL." },
                                    "changes": { "type": "array", "items": { "$ref": "#/components/schemas/ProposalChange" }, "minItems": 1, "maxItems": 100 }
                                },
                                "required": ["changes"]
                            }
                        }
                    }
                },
                "responses": {
                    "202": accepted_operation_response(),
                    "400": problem_response("Invalid proposal or mixed owners"),
                    "403": problem_response("Permission denied"),
                    "429": problem_response("Pending proposal limit reached (50)")
                }
            }
        }),
    );

    paths.insert(
        "/v1/proposals/{proposal_id}".into(),
        json!({
            "parameters": [
                { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "get": {
                "operationId": "get_proposal",
                "summary": "Get a Proposal with live current snapshots of targeted records",
                "tags": ["proposals"],
                "responses": {
                    "200": {
                        "description": "Proposal detail.",
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Proposal" } } }
                    },
                    "404": problem_response("Not found")
                }
            }
        }),
    );

    paths.insert(
        "/v1/proposals/{proposal_id}:approve".into(),
        json!({
            "parameters": [
                { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "post": {
                "operationId": "approve_proposal",
                "summary": "Approve a pending Proposal and apply all changes atomically (human or non-agent app with proposals:decide)",
                "tags": ["proposals"],
                "requestBody": {
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "edits": { "type": "array", "items": { "$ref": "#/components/schemas/ProposalChange" } },
                                    "note": { "type": "string" },
                                    "force": { "type": "boolean" }
                                }
                            }
                        }
                    }
                },
                "responses": {
                    "200": { "description": "Approved proposal and completed Operation." },
                    "403": problem_response("Only authorized signed-in people or non-agent apps with proposals:decide can approve proposals"),
                    "412": problem_response("Proposal is not pending or base_etag conflict")
                }
            }
        }),
    );

    paths.insert(
        "/v1/proposals/{proposal_id}:reject".into(),
        json!({
            "parameters": [
                { "name": "proposal_id", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "post": {
                "operationId": "reject_proposal",
                "summary": "Reject a pending Proposal and complete its linked Operation with an error (human or non-agent app with proposals:decide)",
                "tags": ["proposals"],
                "requestBody": {
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "reason": { "type": "string" }
                                }
                            }
                        }
                    }
                },
                "responses": {
                    "200": { "description": "Rejected proposal and completed Operation." },
                    "403": problem_response("Only authorized signed-in people or non-agent apps with proposals:decide can reject proposals"),
                    "412": problem_response("Proposal is not pending")
                }
            }
        }),
    );

    paths.insert(
        "/v1/links".into(),
        json!({
            "get": {
                "operationId": "list_links",
                "summary": "List cross-record links touching a resource path",
                "tags": ["platform"],
                "parameters": [
                    { "name": "path", "in": "query", "required": true, "schema": { "type": "string" } },
                    { "name": "relation", "in": "query", "schema": { "type": "string" } },
                    { "name": "direction", "in": "query", "schema": { "type": "string", "enum": ["from", "to", "both"] } }
                ],
                "responses": {
                    "200": {
                        "description": "Visible links.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Link" } }
                                    },
                                    "required": ["results"]
                                }
                            }
                        }
                    }
                }
            },
            "post": {
                "operationId": "create_link",
                "summary": "Create a cross-record link",
                "tags": ["platform"],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": { "$ref": "#/components/schemas/Link" }
                        }
                    }
                },
                "responses": {
                    "200": {
                        "description": "Created link.",
                        "content": { "application/json": { "schema": { "$ref": "#/components/schemas/Link" } } }
                    }
                }
            },
            "delete": {
                "operationId": "delete_link",
                "summary": "Delete a cross-record link",
                "tags": ["platform"],
                "parameters": [
                    { "name": "from_path", "in": "query", "required": true, "schema": { "type": "string" } },
                    { "name": "relation", "in": "query", "required": true, "schema": { "type": "string" } },
                    { "name": "to_path", "in": "query", "required": true, "schema": { "type": "string" } }
                ],
                "responses": {
                    "200": { "description": "Deleted link confirmation." }
                }
            }
        }),
    );

    paths.insert(
        "/v1/types".into(),
        json!({
            "get": {
                "operationId": "list_types",
                "summary": "List registered dynamic collections (including fields and optional CEL policy)",
                "tags": ["platform"],
                "responses": { "200": { "description": "Collection schemas." } }
            },
            "post": {
                "operationId": "create_type",
                "summary": "Register a new dynamic collection with optional CEL policy (admin)",
                "tags": ["platform"],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "name": { "type": "string", "description": "Collection segment or parent-qualified key (kebab-case or snake_case, e.g. `work-items` or `projects/tasks`)." },
                                    "parent": { "type": "string", "description": "Optional parent collection key (e.g. `projects` or `users`)." },
                                    "type_name": { "type": "string" },
                                    "id_prefix": { "type": "string" },
                                    "description": { "type": "string" },
                                    "fields": { "type": "array", "items": { "$ref": "#/components/schemas/FieldSchema" } },
                                    "policy": { "$ref": "#/components/schemas/CollectionPolicy" }
                                },
                                "required": ["name"]
                            }
                        }
                    }
                },
                "responses": {
                    "200": { "description": "Created collection." },
                    "400": problem_response("Invalid schema or CEL policy")
                }
            }
        }),
    );

    paths.insert(
        "/v1/types/{name}".into(),
        json!({
            "parameters": [
                { "name": "name", "in": "path", "required": true, "schema": { "type": "string" } }
            ],
            "get": {
                "operationId": "get_type",
                "summary": "Get a dynamic collection schema",
                "tags": ["platform"],
                "responses": {
                    "200": { "description": "Collection schema." },
                    "404": problem_response("Not found")
                }
            },
            "patch": {
                "operationId": "update_type",
                "summary": "Update a dynamic collection's metadata, fields, or CEL policy (admin)",
                "tags": ["platform"],
                "requestBody": {
                    "required": true,
                    "content": {
                        "application/json": {
                            "schema": {
                                "type": "object",
                                "properties": {
                                    "description": { "type": "string" },
                                    "fields": { "type": "array", "items": { "$ref": "#/components/schemas/FieldSchema" } },
                                    "policy": {
                                        "oneOf": [
                                            { "$ref": "#/components/schemas/CollectionPolicy" },
                                            { "type": "null" }
                                        ]
                                    }
                                }
                            }
                        }
                    }
                },
                "responses": {
                    "200": { "description": "Updated collection schema." },
                    "400": problem_response("Invalid schema or CEL policy"),
                    "404": problem_response("Not found")
                }
            },
            "delete": {
                "operationId": "delete_type",
                "summary": "Delete a dynamic collection (admin)",
                "tags": ["platform"],
                "parameters": [
                    { "name": "force", "in": "query", "description": "Delete even if live records exist.", "schema": { "type": "boolean" } }
                ],
                "responses": {
                    "200": { "description": "Deleted collection confirmation." },
                    "404": problem_response("Not found"),
                    "412": problem_response("Collection has live records or is referenced by another collection")
                }
            }
        }),
    );

    paths.insert(
        "/v1/blobs".into(),
        json!({
            "get": {
                "operationId": "list_blobs",
                "summary": "List content-addressed blobs",
                "tags": ["blobs"],
                "responses": {
                    "200": {
                        "description": "Blob list.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Blob" } }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "post": {
                "operationId": "upload_blob",
                "summary": "Upload raw bytes to content-addressed blob storage",
                "tags": ["blobs"],
                "responses": {
                    "200": {
                        "description": "Uploaded blob metadata.",
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/Blob" } }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/ai/capabilities".into(),
        json!({
            "get": {
                "operationId": "get_ai_capabilities",
                "summary": "Inspect available local/cloud AI capability tiers and remaining quota",
                "tags": ["ai"],
                "responses": { "200": { "description": "AI capabilities." } }
            }
        }),
    );

    paths.insert(
        "/v1/ai:generate".into(),
        json!({
            "post": {
                "operationId": "generate_ai",
                "summary": "Run Homestead-brokered AI generation or structured JSON extraction",
                "tags": ["ai"],
                "responses": { "200": { "description": "AI generation result or SSE stream." } }
            }
        }),
    );

    paths.insert(
        "/v1/groups".into(),
        json!({
            "get": {
                "operationId": "list_groups",
                "summary": "List subject groups",
                "tags": ["permissions"],
                "responses": {
                    "200": {
                        "description": "Group list.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Group" } }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "post": {
                "operationId": "create_group",
                "summary": "Create a subject group (admin)",
                "tags": ["permissions"],
                "responses": {
                    "200": {
                        "description": "Created group.",
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/Group" } }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/groups/{id}".into(),
        json!({
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
            "get": {
                "operationId": "get_group",
                "summary": "Get a group and its members",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Group with members." } }
            },
            "patch": {
                "operationId": "update_group",
                "summary": "Update group metadata (admin or group manager)",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Updated group." } }
            },
            "delete": {
                "operationId": "delete_group",
                "summary": "Delete a group (admin)",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Deleted." } }
            }
        }),
    );

    paths.insert(
        "/v1/groups/{id}/members".into(),
        json!({
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
            "get": {
                "operationId": "list_group_members",
                "summary": "List direct non-expired members of a group",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Group members." } }
            },
            "post": {
                "operationId": "add_group_member",
                "summary": "Add a subject (users/*, superusers/*, apps/*, or nested groups/*) to a group",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Added group member." } }
            }
        }),
    );

    paths.insert(
        "/v1/grants".into(),
        json!({
            "get": {
                "operationId": "list_grants",
                "summary": "List active per-record, per-collection, or per-blob grants",
                "tags": ["permissions"],
                "parameters": [
                    { "name": "subject", "in": "query", "schema": { "type": "string" } },
                    { "name": "resource", "in": "query", "schema": { "type": "string" } },
                    { "name": "effect", "in": "query", "schema": { "type": "string", "enum": ["allow", "require_proposal", "deny"] } }
                ],
                "responses": {
                    "200": {
                        "description": "Grant list.",
                        "content": {
                            "application/json": {
                                "schema": {
                                    "type": "object",
                                    "properties": {
                                        "results": { "type": "array", "items": { "$ref": "#/components/schemas/Grant" } }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            "post": {
                "operationId": "create_grant",
                "summary": "Create an allow, require_proposal, or deny grant",
                "tags": ["permissions"],
                "responses": {
                    "200": {
                        "description": "Created grant.",
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/Grant" } }
                        }
                    }
                }
            }
        }),
    );

    paths.insert(
        "/v1/grants/{id}".into(),
        json!({
            "parameters": [{ "name": "id", "in": "path", "required": true, "schema": { "type": "string" } }],
            "delete": {
                "operationId": "delete_grant",
                "summary": "Revoke a grant",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Revoked." } }
            }
        }),
    );

    paths.insert(
        "/v1/tokens:attenuate".into(),
        json!({
            "post": {
                "operationId": "attenuate_token",
                "summary": "Mint a strictly narrower, shorter-lived, or CEL-constrained child token from the caller's token",
                "tags": ["permissions"],
                "responses": { "200": { "description": "Attenuated bearer token (shown once)." } }
            }
        }),
    );

    paths.insert(
        "/v1/changes:stream".into(),
        json!({
            "get": {
                "operationId": "stream_changes",
                "summary": "Real-time Server-Sent Events (SSE) stream of permission-filtered and field-redacted changes",
                "tags": ["realtime"],
                "parameters": [
                    { "name": "collections", "in": "query", "description": "Optional comma-separated collection names (e.g. tasks,projects/tasks,operations,proposals).", "schema": { "type": "string" } },
                    { "name": "parent", "in": "query", "description": "Optional parent resource path prefix filter (e.g. `projects/pr1`).", "schema": { "type": "string" } },
                    { "name": "filter", "in": "query", "description": "Optional AEP-160 CEL predicate evaluated against redacted snapshots.", "schema": { "type": "string" } },
                    { "name": "since", "in": "query", "description": "Optional integer cursor to resume from (or pass Last-Event-ID header). Omit to tail from now.", "schema": { "type": "integer" } }
                ],
                "responses": {
                    "200": {
                        "description": "text/event-stream emitting ready, upsert, remove, and error events.",
                        "content": { "text/event-stream": { "schema": { "type": "string" } } }
                    },
                    "400": problem_response("Invalid filter or cursor"),
                    "401": problem_response("Unauthenticated"),
                    "403": problem_response("Permission denied (including filtering on redacted fields)")
                }
            }
        }),
    );

    paths.insert(
        "/v1/policies:explain".into(),
        json!({
            "post": {
                "operationId": "explain_policy",
                "summary": "Dry-run policy simulator returning decision, redacted fields, SQL pushdown mode, and rule trace (admin)",
                "tags": ["permissions"],
                "responses": {
                    "200": {
                        "description": "Explain trace.",
                        "content": {
                            "application/json": { "schema": { "$ref": "#/components/schemas/PolicyExplainResult" } }
                        }
                    }
                }
            }
        }),
    );

    // Auth v2 (isolated superusers + built-in users email/password + settings)
    for (p, summary, method) in [
        ("/v1/auth/config", "Public authentication configuration (signup mode, password policy, OAuth providers)", "get"),
        ("/v1/auth/me", "Current authenticated principal, groups, and account snapshot", "get"),
        ("/v1/auth:signUp", "Self-service user registration (subject to signup_mode)", "post"),
        ("/v1/auth:signInWithPassword", "End-user email + password sign-in", "post"),
        ("/v1/auth:signOut", "Revoke current session token and clear cookie", "post"),
        ("/v1/auth:changePassword", "Change password for the signed-in user or superuser (blocked for agents)", "post"),
        ("/v1/auth:requestPasswordReset", "Request a one-time password reset token (no account enumeration)", "post"),
        ("/v1/auth:confirmPasswordReset", "Consume a password reset token and set a new password", "post"),
        ("/v1/auth:createInvite", "Create an invite_only registration token (superuser only)", "post"),
        ("/v1/superusers:bootstrap", "First-run creation of the initial isolated superuser", "post"),
        ("/v1/superusers:signInWithPassword", "Operator superuser email + password sign-in", "post"),
        ("/v1/users/{id}:setPassword", "Set or rotate a user's password (superuser only)", "post"),
        ("/v1/users/{id}:createPasswordResetToken", "Mint a one-time password reset token for a user (superuser only)", "post"),
        ("/v1/users/{id}:revokeSessions", "Revoke all active sessions and close live SSE/MCP streams for a user", "post"),
        ("/v1/users/{id}:impersonate", "Mint a short-lived, audited impersonation session token for a user (superuser only)", "post"),
        ("/v1/auth/oauth/{provider}:start", "Start external OAuth2/OIDC sign-in or account linking (PKCE S256 + state)", "post"),
        ("/v1/auth/oauth/{provider}/callback", "Complete external OAuth2/OIDC callback and issue user session", "get"),
        ("/v1/auth/identities", "List external OAuth identities linked to the signed-in user", "get"),
        ("/v1/auth/identities/{id}", "Unlink an external OAuth identity (blocks removing last login method)", "delete"),
        ("/oauth/device/authorize", "Start an RFC 8628 Device Authorization Grant for a headless CLI or background agent", "post"),
        ("/v1/device-authorizations/{code}", "Inspect a pending RFC 8628 device authorization code (human only)", "get"),
        ("/v1/device-authorizations/{code}:approve", "Approve a pending device authorization with scoped, attenuated agent token (human only)", "post"),
        ("/v1/device-authorizations/{code}:deny", "Deny a pending device authorization (human only)", "post"),
    ] {
        paths.insert(
            p.into(),
            json!({
                method: {
                    "summary": summary,
                    "responses": { "200": { "description": "Success" } }
                }
            }),
        );
    }
    paths.insert(
        "/v1/auth/oauth/providers".into(),
        json!({
            "get": { "summary": "List configured external OAuth2/OIDC providers (superuser only)", "responses": { "200": { "description": "Provider list" } } },
            "post": { "summary": "Create or update an external OAuth2/OIDC provider (superuser only)", "responses": { "200": { "description": "Saved provider" } } }
        }),
    );
    paths.insert(
        "/v1/auth/oauth/providers/{id}".into(),
        json!({
            "delete": { "summary": "Delete an external OAuth2/OIDC provider (superuser only)", "responses": { "200": { "description": "Deleted" } } }
        }),
    );
    paths.insert(
        "/v1/auth/settings".into(),
        json!({
            "get": { "summary": "Read instance auth settings (superuser only)", "responses": { "200": { "description": "AuthSettings" } } },
            "patch": { "summary": "Update instance auth settings (superuser only)", "responses": { "200": { "description": "AuthSettings" } } }
        }),
    );
    paths.insert(
        "/v1/superusers".into(),
        json!({
            "get": { "summary": "List isolated superuser operators (superuser only)", "responses": { "200": { "description": "Superuser list" } } },
            "post": { "summary": "Create a superuser operator (superuser only)", "responses": { "200": { "description": "Created superuser" } } }
        }),
    );
    paths.insert(
        "/v1/superusers/{id}".into(),
        json!({
            "delete": { "summary": "Delete a superuser operator (refuses deleting last superuser)", "responses": { "200": { "description": "Deleted" } } }
        }),
    );

    // Lifecycle Hooks, Custom Actions & Pull Workers management routes.
    paths.insert(
        "/v1/workers".into(),
        json!({
            "get": { "summary": "List registered Pull Workers (superuser only)", "responses": { "200": { "description": "Worker list" } } },
            "post": { "summary": "Create a Pull Worker and issue a one-time hbw_ token (superuser only)", "responses": { "200": { "description": "Created worker + token" } } }
        }),
    );
    paths.insert(
        "/v1/workers/{id}".into(),
        json!({
            "get": { "summary": "Get Pull Worker status", "responses": { "200": { "description": "Worker" } } },
            "patch": { "summary": "Update Pull Worker metadata or disabled flag", "responses": { "200": { "description": "Updated worker" } } },
            "delete": { "summary": "Delete an unreferenced Pull Worker", "responses": { "200": { "description": "Deleted" } } }
        }),
    );
    paths.insert(
        "/v1/workers/{id}:poll".into(),
        json!({
            "post": { "summary": "Long-poll for pending hook/action invocations (worker token)", "responses": { "200": { "description": "Leased invocations" } } }
        }),
    );
    paths.insert(
        "/v1/hooks".into(),
        json!({
            "get": { "summary": "List lifecycle hooks (superuser only)", "responses": { "200": { "description": "Hook list" } } },
            "post": { "summary": "Create a before_* or after_* lifecycle hook (superuser only)", "responses": { "200": { "description": "Created hook" } } }
        }),
    );
    paths.insert(
        "/v1/hooks/{id}".into(),
        json!({
            "get": { "summary": "Get a lifecycle hook", "responses": { "200": { "description": "Hook" } } },
            "patch": { "summary": "Update a lifecycle hook", "responses": { "200": { "description": "Updated hook" } } },
            "delete": { "summary": "Delete a lifecycle hook", "responses": { "200": { "description": "Deleted" } } }
        }),
    );
    paths.insert(
        "/v1/actions".into(),
        json!({
            "get": { "summary": "List registered Custom Actions (superuser only)", "responses": { "200": { "description": "Action list" } } },
            "post": { "summary": "Register a typed Custom Action (superuser only)", "responses": { "200": { "description": "Created action" } } }
        }),
    );
    paths.insert(
        "/v1/actions/{id}".into(),
        json!({
            "get": { "summary": "Get a Custom Action", "responses": { "200": { "description": "Action" } } },
            "patch": { "summary": "Update a Custom Action", "responses": { "200": { "description": "Updated action" } } },
            "delete": { "summary": "Delete a Custom Action", "responses": { "200": { "description": "Deleted" } } }
        }),
    );
    paths.insert(
        "/v1/invocations".into(),
        json!({
            "get": { "summary": "List durable hook/action invocations and dead letters (superuser only)", "responses": { "200": { "description": "Invocation list" } } }
        }),
    );
    paths.insert(
        "/v1/invocations/{id}:replay".into(),
        json!({
            "post": { "summary": "Re-enqueue a failed or dead-letter async invocation (superuser only)", "responses": { "200": { "description": "Replayed invocation" } } }
        }),
    );

    // Dynamic Custom Action invocation paths.
    for action in actions.iter().filter(|a| a.enabled) {
        let mut responses = Map::new();
        if action.execution_mode == ExecutionMode::Sync {
            responses.insert(
                "200".into(),
                json!({
                    "description": "Action output",
                    "content": { "application/json": { "schema": action.output_schema } }
                }),
            );
        }
        responses.insert("202".into(), accepted_operation_response());
        responses.insert("400".into(), problem_response("Invalid action input"));
        responses.insert("403".into(), problem_response("Permission denied"));
        let mut op = json!({
            "operationId": format!("invokeAction_{}", to_pascal_case(&action.id)),
            "summary": if !action.display_name.is_empty() { action.display_name.clone() } else { format!("Invoke {}", action.path) },
            "description": action.description,
            "requestBody": {
                "required": true,
                "content": { "application/json": { "schema": action.input_schema } }
            },
            "responses": responses,
        });
        let path_key = match (&action.scope, action.collection.as_deref()) {
            (ActionScope::Collection, Some(coll_name)) => {
                if let Some(c) = collections.iter().find(|c| c.name == coll_name) {
                    let anc = c.aep_ancestor_params(collections);
                    if !anc.is_empty() {
                        op["parameters"] = Value::Array(
                            anc.iter()
                                .map(|(_, p)| {
                                    json!({
                                        "name": p,
                                        "in": "path",
                                        "required": true,
                                        "schema": { "type": "string" }
                                    })
                                })
                                .collect(),
                        );
                    }
                    format!("/v1/{}:{}", c.aep_collection_pattern(collections), action.name)
                } else {
                    format!("/v1/{coll_name}:{}", action.name)
                }
            }
            (ActionScope::Record, Some(coll_name)) => {
                if let Some(c) = collections.iter().find(|c| c.name == coll_name) {
                    let mut params: Vec<Value> = c
                        .aep_ancestor_params(collections)
                        .iter()
                        .map(|(_, p)| {
                            json!({
                                "name": p,
                                "in": "path",
                                "required": true,
                                "schema": { "type": "string" }
                            })
                        })
                        .collect();
                    let singular = if c.type_name.is_empty() {
                        c.segment().to_string()
                    } else {
                        c.type_name.clone()
                    };
                    let leaf_param = if c.parent.is_none() {
                        "id".to_string()
                    } else {
                        format!("{}_id", singular.replace('-', "_"))
                    };
                    params.push(json!({
                        "name": leaf_param,
                        "in": "path",
                        "required": true,
                        "schema": { "type": "string" }
                    }));
                    op["parameters"] = Value::Array(params);
                    format!(
                        "/v1/{}/{{{}}}:{}",
                        c.aep_collection_pattern(collections),
                        leaf_param,
                        action.name
                    )
                } else {
                    op["parameters"] = json!([{
                        "name": "id",
                        "in": "path",
                        "required": true,
                        "schema": { "type": "string" }
                    }]);
                    format!("/v1/{coll_name}/{{id}}:{}", action.name)
                }
            }
            _ => format!("/v1/actions/{}:invoke", action.id),
        };
        paths.insert(path_key, json!({ "post": op }));
    }

    json!({
        "openapi": "3.1.0",
        "info": {
            "title": format!("{homestead_name} API"),
            "version": "1.0.0",
            "description": "AEP-compliant Homestead personal backend API synthesized from live collections."
        },
        "servers": [{ "url": server_url }],
        "security": [{ "bearerAuth": [] }],
        "components": {
            "securitySchemes": {
                "bearerAuth": {
                    "type": "http",
                    "scheme": "bearer"
                }
            },
            "schemas": schemas
        },
        "paths": paths
    })
}

pub async fn get_spec(
    State(hub): State<AppState>,
    headers: HeaderMap,
) -> ApiResult {
    let who = crate::auth::require_read_or_admin_nav(&hub, &headers)?;
    let collections = match &who {
        Principal::App { .. } => hub
            .collections()?
            .into_iter()
            .filter(|c| who.can(homestead_core::Access::Read, &c.name))
            .collect(),
        _ => hub.collections()?,
    };
    let name = hub
        .store
        .setting("homestead_name")?
        .unwrap_or_else(|| "Homestead".into());
    let server_url = oauth::base_url(&hub, &headers);
    let hooks = hub.store.list_hooks(None, None).unwrap_or_default();
    let mut actions = hub.store.list_actions(None).unwrap_or_default();
    for local in hub.extensions.local_actions_snapshot() {
        let s = &local.spec;
        actions.push(Action {
            path: format!("actions/{}", s.id),
            id: s.id.clone(),
            name: s.name.clone(),
            scope: s.scope,
            collection: s.collection.clone(),
            display_name: s.display_name.clone(),
            description: s.description.clone(),
            enabled: true,
            execution_mode: ExecutionMode::Sync,
            input_schema: s.input_schema.clone(),
            output_schema: s.output_schema.clone(),
            transport: homestead_core::TransportKind::Pull,
            worker_id: None,
            http_url: None,
            has_http_secret: false,
            http_headers: Default::default(),
            ai_config: None,
            timeout_ms: 15_000,
            max_attempts: 1,
            allow_cel: s.allow_cel.clone(),
            require_proposal_cel: s.require_proposal_cel.clone(),
            expose_mcp: s.expose_mcp,
            token_mode: homestead_core::TokenMode::None,
            token_scopes: Vec::new(),
            create_time: String::new(),
            update_time: String::new(),
        });
    }
    let spec = build_openapi_with_automation(&name, &server_url, &collections, &hooks, &actions);
    let mut res = (StatusCode::OK, axum::Json(spec)).into_response();
    let h = res.headers_mut();
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(res)
}

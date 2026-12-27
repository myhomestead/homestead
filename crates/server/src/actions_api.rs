//! HTTP handlers and execution engine for typed Custom Actions (`docs/hooks-and-actions.md`).
//!
//! Management routes (superuser-only, blocked for `is_agent == true`):
//! - `GET/POST /v1/actions`
//! - `GET/PATCH/DELETE /v1/actions/{id}`
//!
//! Invocation routes (governed by Permissions v2 CEL `allow_cel` / `require_proposal_cel`):
//! - `POST /v1/{collection}:{action_name}` (`scope = "collection"`)
//! - `POST /v1/{collection}/{id}:{action_name}` (`scope = "record"`)
//! - `POST /v1/actions/{id}:invoke` (`scope = "global"` or direct by action ID)

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use homestead_core::policy::{eval_policy_condition, PolicyEvalContext};
use homestead_core::{
    Access, Action, ActionScope, ActorContext, CreateActionInput, CreateProposalInput, Error,
    ExecutionMode, Principal, ProposalChange, Result, UpdateActionInput,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::auth::{actor_from_headers, require, Auth};
use crate::hooks_api::require_hook_admin;
use crate::hooks_runtime::{dispatch_sync_invocation, SyncDispatchError};
use crate::proposals::{accepted_operation, MutationOutcome};
use crate::{ok_json, ops, parse_json, ApiError, ApiResult, AppState, Hub};

// ── Management CRUD ─────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct ListActionsQuery {
    collection: Option<String>,
}

pub async fn list_actions(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListActionsQuery>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let results = hub.store.list_actions(q.collection.as_deref())?;
    ok_json(json!({ "results": results }))
}

pub async fn create_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let input: CreateActionInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid action body: {e}"))))?;
    let action = hub.store.create_action(input)?;
    let _ = hub.store.log_auth(&who.path(), "action.create", &action.path);
    hub.notify_tools_changed();
    ok_json(action)
}

pub async fn get_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    ok_json(hub.store.get_action(&id)?)
}

pub async fn update_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    let val = parse_json(&body)?;
    let patch: UpdateActionInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid action update: {e}"))))?;
    let action = hub.store.update_action(&id, patch)?;
    let _ = hub.store.log_auth(&who.path(), "action.update", &action.path);
    hub.notify_tools_changed();
    ok_json(action)
}

pub async fn delete_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_hook_admin(&hub, &who)?;
    hub.store.delete_action(&id)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "action.delete", &format!("actions/{id}"));
    hub.notify_tools_changed();
    ok_json(json!({ "deleted": true }))
}

/// Handles `POST /v1/actions/{id}:invoke` (for global actions or direct invocation by ID).
pub async fn action_method(
    State(hub): State<AppState>,
    Path(id_method): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST /v1/actions/{id_method} needs a method, such as :invoke"
        ))));
    };
    if method != "invoke" {
        return Err(ApiError(Error::NotFound(format!(
            "no method named \"{method}\" on actions"
        ))));
    }
    let who = require(&hub, &headers)?;
    let actor = actor_from_headers(&hub, &headers, &who)?;
    let mut input = if body.is_empty() {
        json!({})
    } else {
        parse_json(&body)?
    };
    if let Some(local) = hub.extensions.find_local_action_by_id(id) {
        let record_id = if local.spec.scope == ActionScope::Record {
            input
                .as_object_mut()
                .and_then(|o| o.remove("record_id"))
                .and_then(|v| v.as_str().map(str::to_string))
                .ok_or_else(|| {
                    ApiError(Error::invalid(
                        "record_id is required when invoking a record-scoped action via :invoke",
                    ))
                })?
        } else {
            String::new()
        };
        let rec_opt = (!record_id.is_empty()).then_some(record_id.as_str());
        return match crate::library::invoke_local_action(&hub, &who, &actor, &local, rec_opt, input)
            .await?
        {
            MutationOutcome::Immediate(val) => ok_json(val),
            MutationOutcome::Pending(op) => Ok(accepted_operation(&op)),
        };
    }
    let action = hub.store.get_action(id)?;
    let record_id = if action.scope == ActionScope::Record {
        input
            .as_object_mut()
            .and_then(|o| o.remove("record_id"))
            .and_then(|v| v.as_str().map(str::to_string))
            .ok_or_else(|| {
                ApiError(Error::invalid(
                    "record_id is required when invoking a record-scoped action via :invoke",
                ))
            })?
    } else {
        String::new()
    };
    let rec_opt = (!record_id.is_empty()).then_some(record_id.as_str());
    match invoke_action(&hub, &who, &actor, &action, rec_opt, input).await? {
        MutationOutcome::Immediate(val) => ok_json(val),
        MutationOutcome::Pending(op) => Ok(accepted_operation(&op)),
    }
}

// ── Validation & Execution Engine ───────────────────────────────────────────

/// Lightweight JSON Schema validator checking object shape, `required` keys, and property `type`.
pub fn validate_action_input(schema: &Value, input: &Value) -> Result<()> {
    let Some(input_obj) = input.as_object() else {
        return Err(Error::invalid("action input must be a JSON object"));
    };
    let Some(schema_obj) = schema.as_object() else {
        return Ok(());
    };
    if let Some(req) = schema_obj.get("required").and_then(Value::as_array) {
        for key in req.iter().filter_map(Value::as_str) {
            if !input_obj.contains_key(key) || input_obj.get(key).is_some_and(Value::is_null) {
                return Err(Error::invalid(format!(
                    "missing required action input field \"{key}\""
                )));
            }
        }
    }
    if let Some(props) = schema_obj.get("properties").and_then(Value::as_object) {
        for (key, prop_schema) in props {
            let Some(val) = input_obj.get(key) else {
                continue;
            };
            if val.is_null() {
                continue;
            }
            if let Some(expected) = prop_schema.get("type").and_then(Value::as_str) {
                let ok = match expected {
                    "string" => val.is_string(),
                    "number" => val.is_number(),
                    "integer" => val.as_i64().is_some() || val.as_u64().is_some(),
                    "boolean" => val.is_boolean(),
                    "array" => val.is_array(),
                    "object" => val.is_object(),
                    _ => true,
                };
                if !ok {
                    return Err(Error::invalid(format!(
                        "action input field \"{key}\" must be of type \"{expected}\""
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Evaluates permissions, optional proposal escalation, and dispatches a Custom Action.
pub async fn invoke_action(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    action: &Action,
    record_id: Option<&str>,
    input: Value,
) -> Result<MutationOutcome<Value>> {
    if !action.enabled {
        return Err(Error::FailedPrecondition(format!(
            "{} is disabled",
            action.path
        )));
    }
    validate_action_input(&action.input_schema, &input)?;

    let record_snap: Option<Value> = match action.scope {
        ActionScope::Record => {
            let coll = action.collection.as_deref().ok_or_else(|| {
                Error::Internal(format!("{} missing collection for record scope", action.path))
            })?;
            let rid = record_id
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| Error::invalid("record_id is required for record action"))?;
            let full_path = if rid.contains('/') {
                rid.to_string()
            } else {
                format!("{coll}/{rid}")
            };
            let rec = ops::visible_by_path(hub, who, &full_path, Access::Read)?;
            if rec.collection != coll {
                return Err(Error::invalid(format!(
                    "record \"{full_path}\" does not belong to collection \"{coll}\""
                )));
            }
            Some(rec.to_json())
        }
        ActionScope::Collection | ActionScope::Global => None,
    };

    let needs_proposal = {
        let eval_ctx = PolicyEvalContext {
            actor,
            record: record_snap.as_ref(),
            next: None,
            input: Some(&input),
            changed_fields: &[],
            ref_resolver: None,
            grant_checker: None,
        };

        if !actor.is_superuser
            && !eval_policy_condition(&action.allow_cel, &eval_ctx).unwrap_or(false)
        {
            return Err(Error::PermissionDenied(format!(
                "{} is not allowed to invoke {}",
                who.path(),
                action.path
            )));
        }

        action
            .require_proposal_cel
            .as_deref()
            .filter(|cel| eval_policy_condition(cel, &eval_ctx).unwrap_or(false))
            .map(str::to_string)
    };

    if let Some(req_cel) = needs_proposal {
        let (_, op) = hub.store.create_proposal(
            who,
            actor,
            CreateProposalInput {
                title: if action.display_name.is_empty() {
                    format!("Invoke {}", action.path)
                } else {
                    action.display_name.clone()
                },
                reason: String::new(),
                policy_reason: format!(
                    "action {} requires approval ({req_cel})",
                    action.path
                ),
                derived_from: Vec::new(),
                changes: vec![ProposalChange::ActionInvoke {
                    action_id: action.id.clone(),
                    collection: action.collection.clone(),
                    record_id: record_id.map(str::to_string),
                    input,
                }],
                approvers: Vec::new(),
                unwrap_single: true,
            },
        )?;
        return Ok(MutationOutcome::Pending(op));
    }

    let payload = json!({
        "kind": "action",
        "action": action.path,
        "action_name": action.name,
        "scope": action.scope.as_str(),
        "collection": action.collection,
        "record_id": record_id,
        "record": record_snap,
        "input": input,
        "actor": actor.to_cel_value(),
        "trigger_depth": actor.trigger_depth,
        "origin_hook": actor.origin_hook,
    });

    match action.execution_mode {
        ExecutionMode::Async => {
            let (op, _inv) = hub.store.create_async_action_invocation(
                action,
                action.collection.as_deref(),
                record_id,
                actor,
                payload,
            )?;
            Ok(MutationOutcome::Pending(op))
        }
        ExecutionMode::Sync => {
            let res = dispatch_sync_invocation(
                hub,
                "action",
                "action",
                &action.id,
                &action.path,
                action.transport,
                action.worker_id.as_deref(),
                action.http_url.as_deref(),
                &action.http_headers,
                action.timeout_ms,
                action.token_mode,
                &action.token_scopes,
                who,
                actor,
                action.collection.as_deref(),
                record_id,
                payload,
            )
            .await
            .map_err(|err| match err {
                SyncDispatchError::Core(e) => e,
                SyncDispatchError::TimedOut(d) => Error::Problem {
                    status: 504,
                    title: "Action timed out".into(),
                    detail: d,
                    field_errors: None,
                },
                SyncDispatchError::Unavailable(d) => Error::Problem {
                    status: 503,
                    title: "Action worker unavailable".into(),
                    detail: d,
                    field_errors: None,
                },
                SyncDispatchError::InvalidResponse(d) => Error::Problem {
                    status: 502,
                    title: "Invalid action response".into(),
                    detail: d,
                    field_errors: None,
                },
            })?;
            let output = res.get("output").cloned().unwrap_or(res);
            Ok(MutationOutcome::Immediate(output))
        }
    }
}

// ── MCP Tool Naming & Schema Helpers ────────────────────────────────────────

fn sanitize_tool_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// Canonical MCP tool name for an exposed Custom Action (e.g. `action_invoices_void`).
pub fn mcp_tool_name_for_action(action: &Action) -> String {
    match (&action.scope, action.collection.as_deref()) {
        (ActionScope::Collection | ActionScope::Record, Some(coll)) => {
            format!(
                "action_{}_{}",
                sanitize_tool_segment(coll),
                sanitize_tool_segment(&action.name)
            )
        }
        _ => format!("action_{}", sanitize_tool_segment(&action.name)),
    }
}

/// Builds the MCP `inputSchema` for an action (adds required `record_id` for record-scoped actions).
pub fn mcp_input_schema_for_action(action: &Action) -> Value {
    let mut schema = action.input_schema.clone();
    if !schema.is_object() {
        schema = json!({"type": "object", "properties": {}});
    }
    if action.scope == ActionScope::Record {
        if let Some(obj) = schema.as_object_mut() {
            let props = obj
                .entry("properties".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(pmap) = props.as_object_mut() {
                pmap.insert(
                    "record_id".into(),
                    json!({
                        "type": "string",
                        "description": format!(
                            "Target record ID in `{}`",
                            action.collection.as_deref().unwrap_or("collection")
                        )
                    }),
                );
            }
            let req = obj
                .entry("required".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = req.as_array_mut() {
                if !arr.iter().any(|v| v.as_str() == Some("record_id")) {
                    arr.insert(0, Value::String("record_id".into()));
                }
            }
        }
    }
    schema
}

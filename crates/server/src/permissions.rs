//! HTTP API handlers for Homestead's granular permissions v2:
//! - Groups (`/v1/groups`, `/v1/groups/{id}`, `/v1/groups/{id}/members`, `/v1/groups/{id}/members/{*member}`)
//! - Grants (`/v1/grants`, `/v1/grants/{id}`, `/v1/{collection}/{id}/grants`)
//! - Token attenuation (`POST /v1/tokens:attenuate`)
//! - Dry-run policy simulator (`POST /v1/policies:explain`)

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use homestead_core::{
    AddGroupMemberInput, CreateGrantInput, CreateGroupInput, Error, ExplainPolicyInput,
    GrantEffect, IssueTokenOptions, Principal,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{raw_token, Auth};
use crate::{ok_json, ops, parse_json, ApiError, ApiResult, AppState, Hub};

fn require_groups_read(who: &Principal) -> Result<(), ApiError> {
    match who {
        Principal::Anonymous => Err(ApiError(Error::Unauthenticated("sign in first".into()))),
        Principal::Superuser { .. } | Principal::User { .. } => Ok(()),
        Principal::App { scopes, .. } => {
            if scopes
                .iter()
                .any(|s| matches!(s.as_str(), "groups:read" | "groups:write" | "*:read" | "*:write"))
            {
                Ok(())
            } else {
                Err(ApiError(Error::PermissionDenied(format!(
                    "{} needs groups:read scope",
                    who.path()
                ))))
            }
        }
    }
}

fn require_groups_write_scope(who: &Principal) -> Result<(), ApiError> {
    if let Principal::App { scopes, .. } = who {
        if !scopes
            .iter()
            .any(|s| matches!(s.as_str(), "groups:write" | "*:write"))
        {
            return Err(ApiError(Error::PermissionDenied(format!(
                "{} needs groups:write scope",
                who.path()
            ))));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

pub async fn list_groups(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    require_groups_read(&who)?;
    let groups = hub.store.list_groups()?;
    ok_json(json!({ "results": groups }))
}

pub async fn create_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_groups_write_scope(&who)?;
    let actor = hub.store.actor_context(&who)?;
    if !actor.is_admin_group() {
        return Err(ApiError(Error::PermissionDenied(
            "only admins can create groups".into(),
        )));
    }
    let body = parse_json(&body)?;
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| homestead_core::ids::generate("grp"));
    let input = CreateGroupInput {
        id,
        display_name: body
            .get("display_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        description: body
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    };
    let group = hub.store.create_group(input)?;
    hub.store
        .log_auth(&who.path(), "group.create", &group.path)?;
    ok_json(group)
}

pub async fn get_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_groups_read(&who)?;
    let group = hub.store.get_group(&id)?;
    let members = hub.store.list_group_members(&id)?;
    let mut val = serde_json::to_value(&group)
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    val["members"] = serde_json::to_value(&members)
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    ok_json(val)
}

pub async fn update_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_groups_write_scope(&who)?;
    let actor = hub.store.actor_context(&who)?;
    if !actor.is_admin_group() && !hub.store.is_group_manager(&actor.principal, &id)? {
        return Err(ApiError(Error::PermissionDenied(format!(
            "only admins or managers of groups/{id} can update it"
        ))));
    }
    let body = parse_json(&body)?;
    let display_name = body.get("display_name").and_then(Value::as_str);
    let description = body.get("description").and_then(Value::as_str);
    let updated = hub.store.update_group(&id, display_name, description)?;
    hub.store
        .log_auth(&who.path(), "group.update", &updated.path)?;
    ok_json(updated)
}

pub async fn delete_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_groups_write_scope(&who)?;
    let actor = hub.store.actor_context(&who)?;
    if !actor.is_admin_group() {
        return Err(ApiError(Error::PermissionDenied(
            "only admins can delete groups".into(),
        )));
    }
    hub.store.delete_group(&id)?;
    hub.store
        .log_auth(&who.path(), "group.delete", &format!("groups/{id}"))?;
    ok_json(json!({}))
}

pub async fn list_group_members(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    require_groups_read(&who)?;
    let members = hub.store.list_group_members(&id)?;
    ok_json(json!({ "results": members }))
}

pub async fn add_group_member(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_groups_write_scope(&who)?;
    let actor = hub.store.actor_context(&who)?;
    if !actor.is_admin_group() && !hub.store.is_group_manager(&actor.principal, &id)? {
        return Err(ApiError(Error::PermissionDenied(format!(
            "only admins or managers of groups/{id} can add members"
        ))));
    }
    let body = parse_json(&body)?;
    let member = body
        .get("member")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("member is required")))?
        .to_string();
    let role = body
        .get("role")
        .and_then(Value::as_str)
        .map(str::to_string);
    let expire_time = body
        .get("expire_time")
        .and_then(Value::as_str)
        .map(str::to_string);
    let added = hub.store.add_group_member(
        &id,
        AddGroupMemberInput {
            member: member.clone(),
            role,
            expire_time,
        },
    )?;
    hub.store.log_auth(
        &who.path(),
        "group.member_add",
        &format!("groups/{id}/{member}"),
    )?;
    ok_json(added)
}

pub async fn remove_group_member(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((id, member)): Path<(String, String)>,
) -> ApiResult {
    require_groups_write_scope(&who)?;
    let actor = hub.store.actor_context(&who)?;
    if !actor.is_admin_group() && !hub.store.is_group_manager(&actor.principal, &id)? {
        return Err(ApiError(Error::PermissionDenied(format!(
            "only admins or managers of groups/{id} can remove members"
        ))));
    }
    let trimmed = member.trim_start_matches('/');
    hub.store.remove_group_member(&id, trimmed)?;
    hub.store.log_auth(
        &who.path(),
        "group.member_remove",
        &format!("groups/{id}/{trimmed}"),
    )?;
    ok_json(json!({}))
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct ListGrantsQuery {
    subject: Option<String>,
    resource: Option<String>,
    effect: Option<String>,
}

pub async fn list_grants(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListGrantsQuery>,
) -> ApiResult {
    let actor = hub.store.actor_context(&who)?;
    let grants = hub.store.list_grants(
        &who,
        &actor,
        q.subject.as_deref(),
        q.resource.as_deref(),
        q.effect.as_deref(),
    )?;
    ok_json(json!({ "results": grants }))
}

pub async fn list_record_grants(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((collection, id)): Path<(String, String)>,
) -> ApiResult {
    list_record_grants_by_path(&hub, &who, &format!("{collection}/{id}"))
}

pub fn list_record_grants_by_path(hub: &crate::Hub, who: &Principal, path: &str) -> ApiResult {
    let parsed = homestead_core::paths::parse_resource_path(path)?;
    let canonical = parsed.full_path();
    // Ensure caller can at least see the record (or is admin).
    if !who.is_admin() {
        ops::visible_by_path(hub, who, &canonical, homestead_core::Access::Read)?;
    } else {
        hub.store.get_by_path(&canonical)?;
    }
    let actor = hub.store.actor_context(who)?;
    let grants = hub
        .store
        .list_grants(who, &actor, None, Some(&canonical), None)?;
    ok_json(json!({ "results": grants }))
}

pub async fn create_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    let subject = body
        .get("subject")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("subject is required")))?
        .to_string();
    let resource = body
        .get("resource")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("resource is required")))?
        .to_string();
    let verbs: Vec<String> = match body.get("verbs") {
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| ApiError(Error::invalid("verbs must be an array of strings")))?,
        None => vec!["read".into()],
    };
    let effect = match body.get("effect").and_then(Value::as_str) {
        Some(raw) => GrantEffect::parse(raw)?,
        None => GrantEffect::Allow,
    };
    let fields: Option<Vec<String>> = match body.get("fields") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|_| ApiError(Error::invalid("fields must be an array of strings")))?,
        ),
    };
    let condition = body
        .get("condition")
        .and_then(Value::as_str)
        .map(str::to_string);
    let expire_time = body
        .get("expire_time")
        .and_then(Value::as_str)
        .map(str::to_string);

    let actor = hub.store.actor_context(&who)?;
    let grant = hub.store.create_grant(
        &who,
        &actor,
        CreateGrantInput {
            subject,
            resource,
            verbs,
            effect,
            fields,
            condition,
            expire_time,
        },
    )?;
    hub.store
        .log_auth(&who.path(), "grant.create", &grant.path)?;
    ok_json(grant)
}

pub async fn delete_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let actor = hub.store.actor_context(&who)?;
    hub.store.delete_grant(&who, &actor, &id)?;
    hub.store
        .log_auth(&who.path(), "grant.revoke", &format!("grants/{id}"))?;
    ok_json(json!({}))
}

// ---------------------------------------------------------------------------
// Token Attenuation
// ---------------------------------------------------------------------------

pub async fn attenuate_token(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let token = raw_token(&headers)
        .ok_or_else(|| ApiError(Error::Unauthenticated("missing caller token".into())))?;
    let body = if body.is_empty() {
        json!({})
    } else {
        parse_json(&body)?
    };
    let opts = parse_issue_token_options(&body)?;
    let issued = hub.store.attenuate_token(token, &who, opts)?;
    hub.store
        .log_auth(&who.path(), "token.attenuate", &issued.principal)?;
    ok_json(issued)
}

pub(crate) fn parse_issue_token_options(body: &Value) -> Result<IssueTokenOptions, ApiError> {
    let scopes: Option<Vec<String>> = match body.get("scopes") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            serde_json::from_value(v.clone())
                .map_err(|_| ApiError(Error::invalid("scopes must be an array of strings")))?,
        ),
    };
    let ttl_seconds = match body.get("ttl_seconds") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_i64()
                .ok_or_else(|| ApiError(Error::invalid("ttl_seconds must be an integer")))?,
        ),
    };
    let expire_time = match body.get("expire_time") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(ApiError(Error::invalid(
                "expire_time must be an RFC 3339 timestamp string",
            )));
        }
    };
    let cel_constraint = match body.get("cel_constraint") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(ApiError(Error::invalid(
                "cel_constraint must be a CEL expression string",
            )));
        }
    };
    Ok(IssueTokenOptions {
        scopes,
        ttl_seconds,
        expire_time,
        cel_constraint,
    })
}

// ---------------------------------------------------------------------------
// Policy Explain Simulator
// ---------------------------------------------------------------------------

/// Appends `matched_hooks` (any enabled `before_*` hooks that would run for `verb` on `resource`)
/// onto a serialized `PolicyExplainResult` JSON object.
pub(crate) fn attach_matched_hooks(
    hub: &Hub,
    verb: &str,
    resource: &str,
    val: &mut Value,
) -> Result<(), ApiError> {
    let before_event = match verb.trim().to_ascii_lowercase().as_str() {
        "create" => Some(homestead_core::HookEvent::BeforeCreate),
        "update" | "extend" => Some(homestead_core::HookEvent::BeforeUpdate),
        "delete" => Some(homestead_core::HookEvent::BeforeDelete),
        _ => None,
    };
    let collection = if hub.store.collection(resource).is_ok() {
        resource.to_string()
    } else if let Ok(p) = homestead_core::paths::parse_resource_path(resource) {
        p.collection
    } else if let Ok(p) = homestead_core::paths::parse_collection_path(resource, false) {
        p.collection
    } else {
        resource.split('/').next().unwrap_or(resource).to_string()
    };
    let matched_hooks: Vec<homestead_core::HookSummary> = match before_event {
        Some(ev) => hub
            .store
            .matching_before_hooks(&collection, ev, None)?
            .into_iter()
            .map(|h| h.summary())
            .collect(),
        None => Vec::new(),
    };
    if let Some(obj) = val.as_object_mut() {
        obj.insert("matched_hooks".into(), json!(matched_hooks));
    }
    Ok(())
}

pub async fn explain_policy(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = parse_json(&body)?;
    let req: ExplainPolicyInput = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("invalid explain request: {e}"))))?;
    let caller_actor = hub.store.actor_context(&who)?;
    let requested = req.actor.trim();
    let is_self = homestead_core::access::is_self_explain(&who, &caller_actor, requested);
    let res = if is_self {
        hub.store.explain_policy_for_actor(
            &who,
            &caller_actor,
            &req.verb,
            &req.resource,
            req.input.as_ref(),
        )?
    } else {
        who.require_admin()?;
        hub.store.explain_policy(&req)?
    };
    let mut val =
        serde_json::to_value(&res).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    attach_matched_hooks(&hub, &req.verb, &req.resource, &mut val)?;
    ok_json(val)
}

// ---------------------------------------------------------------------------
// Agent Guardrails (Global Kill Switch & Per-Agent Circuit Breakers)
// ---------------------------------------------------------------------------

fn require_human_superuser(who: &Principal, action: &str) -> Result<(), ApiError> {
    if !matches!(who, Principal::Superuser { .. }) {
        return Err(ApiError(Error::PermissionDenied(format!(
            "only a signed-in human superuser can {action}"
        ))));
    }
    Ok(())
}

/// `GET /v1/homestead/agent-guardrails` — Returns the global `agent_mode` and per-agent limits.
pub async fn get_agent_guardrails(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    if matches!(who, Principal::Anonymous) {
        return Err(ApiError(Error::Unauthenticated("sign in first".into())));
    }
    let guardrails = hub.store.agent_guardrails()?;
    if who.is_admin() {
        let limits = hub.store.list_agent_write_limits()?;
        ok_json(json!({
            "agent_mode": guardrails.agent_mode,
            "update_time": guardrails.update_time,
            "write_limits": limits,
        }))
    } else {
        ok_json(guardrails)
    }
}

#[derive(Deserialize)]
struct PatchAgentGuardrailsBody {
    agent_mode: String,
}

/// `PATCH /v1/homestead/agent-guardrails` — Updates the global `agent_mode` kill switch.
pub async fn patch_agent_guardrails(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    require_human_superuser(&who, "update global agent guardrails")?;
    let val = parse_json(&body)?;
    let req: PatchAgentGuardrailsBody = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid agent-guardrails body: {e}"))))?;
    let mode = homestead_core::AgentMode::parse(&req.agent_mode)?;
    let updated = hub.store.set_agent_mode(mode)?;
    let _ = hub.store.log_auth(
        &who.path(),
        "guardrails.agent_mode",
        &format!("agent_mode={}", mode.as_str()),
    );
    ok_json(updated)
}

/// `GET /v1/apps/{id}/guardrails` — Returns per-agent write-rate circuit breakers for `apps/{id}`.
pub async fn get_app_guardrails(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    let app = hub.store.app(&id)?;
    let limits = hub.store.get_agent_write_limits(&app.id)?;
    ok_json(json!({
        "app_id": app.id,
        "client_kind": app.client_kind,
        "write_limits": limits,
    }))
}

/// `PATCH /v1/apps/{id}/guardrails` — Sets or clears per-agent write-rate circuit breakers.
pub async fn patch_app_guardrails(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    require_human_superuser(&who, "configure per-agent write limits")?;
    let app = hub.store.app(&id)?;
    let val = parse_json(&body)?;
    let input: homestead_core::SetAgentWriteLimitsInput = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("invalid app guardrails body: {e}"))))?;
    if input.max_writes_per_hour.is_none()
        && input.max_deletes_per_day.is_none()
        && input.on_limit.is_none()
    {
        hub.store.delete_agent_write_limits(&app.id)?;
        let _ = hub
            .store
            .log_auth(&who.path(), "guardrails.write_limits.clear", &app.path);
        return ok_json(json!({
            "app_id": app.id,
            "write_limits": Value::Null,
        }));
    }
    let updated = hub.store.set_agent_write_limits(&app.id, input)?;
    let _ = hub
        .store
        .log_auth(&who.path(), "guardrails.write_limits.set", &app.path);
    ok_json(updated)
}


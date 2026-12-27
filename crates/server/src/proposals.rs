//! HTTP handlers for AEP-151 Long-Running Operations (`/v1/operations*`)
//! and Human-in-the-Loop Proposals (`/v1/proposals*`).

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use homestead_core::{
    AppliedChange, ApproveProposalOptions, CreateProposalInput, Error, HookEvent, Operation,
    Principal, ProposalChange,
};
use serde::Deserialize;
use serde_json::json;

use crate::auth::Auth;
use crate::{ok_json, ops, parse_json, ApiError, ApiResult, AppState, Hub};

/// Result of a policy-gated mutation: either applied immediately (`200 OK`)
/// or staged as a Proposal linked to an AEP-151 Operation (`202 Accepted`).
pub enum MutationOutcome<T> {
    Immediate(T),
    Pending(Operation),
}

/// Formats an AEP-151 `202 Accepted` response with `Location: /v1/operations/{id}`.
pub fn accepted_operation(op: &Operation) -> Response {
    let mut res = (StatusCode::ACCEPTED, Json(op)).into_response();
    if let Ok(loc) = HeaderValue::from_str(&format!("/v1/{}", op.path)) {
        res.headers_mut().insert(header::LOCATION, loc);
    }
    res
}

#[derive(Deserialize, Default)]
pub struct ListOperationsQuery {
    done: Option<bool>,
    max_page_size: Option<i64>,
}

pub async fn list_operations(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListOperationsQuery>,
) -> ApiResult {
    let results = hub
        .store
        .list_operations(&who, q.done, q.max_page_size.unwrap_or(50))?;
    ok_json(json!({ "results": results }))
}

pub async fn get_operation(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let op = hub.store.get_operation(&who, &id)?;
    ok_json(op)
}

pub async fn operation_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST operations/{id_method} needs a method, such as {id_method}:cancel"
        ))));
    };
    match method {
        "cancel" => {
            let op = hub.store.cancel_operation(&who, id)?;
            let _ = hub
                .store
                .log_auth(&who.path(), "operation.cancel", &op.path);
            ok_json(op)
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\" on operations"
        )))),
    }
}

#[derive(Deserialize, Default)]
pub struct ListProposalsQuery {
    status: Option<String>,
    can_decide: Option<bool>,
    max_page_size: Option<i64>,
}

pub async fn list_proposals(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListProposalsQuery>,
) -> ApiResult {
    let results = hub.store.list_proposals_filtered(
        &who,
        q.status.as_deref(),
        q.can_decide.unwrap_or(false),
        q.max_page_size.unwrap_or(50),
    )?;
    ok_json(json!({ "results": results }))
}

#[derive(Deserialize)]
struct CreateProposalBody {
    #[serde(default)]
    title: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    derived_from: Vec<String>,
    #[serde(default)]
    approvers: Vec<String>,
    changes: Vec<ProposalChange>,
}

pub async fn create_proposal(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let val = parse_json(&body)?;
    let req: CreateProposalBody = serde_json::from_value(val)
        .map_err(|e| ApiError(Error::invalid(format!("proposal body isn't valid: {e}"))))?;
    let actor = hub.store.actor_context(&who)?;
    if actor.is_agent {
        let mode = hub.store.agent_mode()?;
        match mode {
            homestead_core::AgentMode::Paused => {
                return Err(ApiError(Error::Problem {
                    status: 503,
                    title: "Agents paused".into(),
                    detail: "all agent access is currently paused by an administrator".into(),
                    field_errors: None,
                }));
            }
            homestead_core::AgentMode::ReadOnly => {
                return Err(ApiError(Error::PermissionDenied(
                    "global agent guardrails are set to read_only".into(),
                )));
            }
            _ => {}
        }
    }
    let (prop, op) = hub.store.create_proposal(
        &who,
        &actor,
        CreateProposalInput {
            title: req.title,
            reason: req.reason,
            policy_reason: String::new(),
            derived_from: req.derived_from,
            approvers: req.approvers,
            changes: req.changes,
            unwrap_single: false,
        },
    )?;
    let _ = hub
        .store
        .log_auth(&who.path(), "proposal.create", &prop.path);
    Ok(accepted_operation(&op))
}

pub async fn get_proposal(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let detail = hub.store.get_proposal_detail(&who, &id)?;
    ok_json(detail)
}

#[derive(Deserialize, Default)]
struct RejectBody {
    reason: Option<String>,
}

#[derive(Deserialize, Default)]
struct RequestChangesBody {
    #[serde(default, alias = "reason")]
    note: String,
}

pub async fn proposal_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST proposals/{id_method} needs a method, such as :approve, :reject, :requestChanges, :revise, or :undo"
        ))));
    };
    let val = if body.is_empty() {
        json!({})
    } else {
        parse_json(&body)?
    };
    match method {
        "approve" => {
            let opts: ApproveProposalOptions = serde_json::from_value(val).map_err(|e| {
                ApiError(Error::invalid(format!("approve body isn't valid: {e}")))
            })?;
            let pending = hub.store.verify_can_approve_proposal(&who, id)?;
            let edited_by_approver = opts.edits.is_some();
            let force = opts.force;
            let mut resolved_changes = opts.edits.unwrap_or(pending.changes);
            run_approval_rechecks(&hub, &who, &mut resolved_changes, force).await?;
            let (prop, op, applied) = hub.store.approve_proposal_with_changes(
                &who,
                id,
                Some(resolved_changes),
                edited_by_approver,
                opts.note,
                force,
            )?;
            run_post_approve_effects(&hub, &who, &applied);
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.approve", &prop.path);
            ok_json(json!({
                "proposal": prop,
                "operation": op,
            }))
        }
        "reject" => {
            let req: RejectBody = serde_json::from_value(val).map_err(|e| {
                ApiError(Error::invalid(format!("reject body isn't valid: {e}")))
            })?;
            let (prop, op) = hub
                .store
                .reject_proposal(&who, id, req.reason.as_deref())?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.reject", &prop.path);
            ok_json(json!({
                "proposal": prop,
                "operation": op,
            }))
        }
        "requestChanges" => {
            let req: RequestChangesBody = serde_json::from_value(val).map_err(|e| {
                ApiError(Error::invalid(format!(
                    "requestChanges body isn't valid: {e}"
                )))
            })?;
            let (prop, op) = hub.store.request_proposal_changes(&who, id, &req.note)?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.request_changes", &prop.path);
            ok_json(json!({
                "proposal": prop,
                "operation": op,
            }))
        }
        "revise" => {
            let req: homestead_core::ReviseProposalInput =
                serde_json::from_value(val).map_err(|e| {
                    ApiError(Error::invalid(format!("revise body isn't valid: {e}")))
                })?;
            let actor = hub.store.actor_context(&who)?;
            if actor.is_agent {
                match hub.store.agent_mode()? {
                    homestead_core::AgentMode::Paused => {
                        return Err(ApiError(Error::Problem {
                            status: 503,
                            title: "Agents paused".into(),
                            detail: "all agent access is currently paused by an administrator"
                                .into(),
                            field_errors: None,
                        }));
                    }
                    homestead_core::AgentMode::ReadOnly => {
                        return Err(ApiError(Error::PermissionDenied(
                            "global agent guardrails are set to read_only".into(),
                        )));
                    }
                    _ => {}
                }
            }
            let (prop, op) = hub.store.revise_proposal(&who, &actor, id, req)?;
            let _ = hub
                .store
                .log_auth(&who.path(), "proposal.revise", &prop.path);
            ok_json(json!({
                "proposal": prop,
                "operation": op,
            }))
        }
        "undo" => {
            let (prop, report) = hub.store.undo_proposal(&who, id)?;
            let _ = hub.store.log_auth(&who.path(), "proposal.undo", &prop.path);
            ok_json(json!({
                "proposal": prop,
                "undo": report,
            }))
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\" on proposals"
        )))),
    }
}

fn run_post_approve_effects(hub: &Hub, approver: &Principal, applied: &[AppliedChange]) {
    let mut schema_changed = false;
    let approver_actor = hub
        .store
        .actor_context(approver)
        .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(approver, false));
    for ch in applied {
        match ch {
            AppliedChange::Record { op, resource } => {
                if *op != "delete" {
                    ops::maybe_index_embedding_pub(hub, approver, resource);
                }
                hub.extensions.fire_after_change(
                    hub,
                    crate::library::RecordEvent {
                        op,
                        collection: resource.collection.clone(),
                        record: (**resource).clone(),
                        actor: approver_actor.clone(),
                        principal: approver.clone(),
                        trigger_depth: 0,
                    },
                );
            }
            AppliedChange::SchemaChanged => {
                schema_changed = true;
            }
            AppliedChange::LinkOrBlob => {}
        }
    }
    if schema_changed {
        hub.extensions.notify_schema_observers(hub);
    }
}

/// Runs `before_*` hooks configured with `recheck_on_approval: true` across
/// every record mutation in a proposal right before approval commit.
///
/// Mutating hooks update the change payloads in place; rejecting hooks abort
/// approval (leaving the proposal pending); `require_proposal` is rejected so
/// approval cannot recursively spawn a nested proposal.
async fn run_approval_rechecks(
    hub: &Hub,
    approver: &Principal,
    changes: &mut [ProposalChange],
    force: bool,
) -> Result<(), ApiError> {
    let actor = hub.store.actor_context(approver)?;
    for change in changes.iter_mut() {
        match change {
            ProposalChange::RecordCreate {
                collection,
                parent,
                id,
                body,
            } => {
                let changed_fields: Vec<String> = body
                    .as_object()
                    .map(|o| o.keys().cloned().collect())
                    .unwrap_or_default();
                let mut hook_next = body.clone();
                if let Some(p) = parent.as_deref().filter(|s| !s.is_empty()) {
                    if let Some(obj) = hook_next.as_object_mut() {
                        obj.insert("parent".into(), serde_json::Value::String(p.to_string()));
                    }
                }
                let outcome = crate::hooks_runtime::run_approval_recheck_hooks(
                    hub,
                    approver,
                    &actor,
                    collection,
                    HookEvent::BeforeCreate,
                    id.as_deref(),
                    None,
                    hook_next,
                    &changed_fields,
                )
                .await?;
                if outcome.mutated {
                    let mut next = outcome.next;
                    if let Some(obj) = next.as_object_mut() {
                        obj.remove("parent");
                    }
                    *body = next;
                }
            }
            ProposalChange::RecordUpdate {
                path,
                patch,
                base_etag,
            } => {
                let parsed = homestead_core::paths::parse_resource_path(path)?;
                let rec = hub.store.get_by_path(&parsed.full_path())?;
                if !force {
                    if let Some(expected) = base_etag.as_deref() {
                        if rec.etag() != expected {
                            return Err(ApiError(Error::FailedPrecondition(format!(
                                "{path} changed since proposal was created (expected {expected}, got {})",
                                rec.etag()
                            ))));
                        }
                    }
                }
                let before_json = rec.to_json();
                let mut next_json = before_json.clone();
                homestead_core::merge::apply(&mut next_json, patch);
                let changed_fields: Vec<String> = patch
                    .as_object()
                    .map(|o| o.keys().cloned().collect())
                    .unwrap_or_default();
                let outcome = crate::hooks_runtime::run_approval_recheck_hooks(
                    hub,
                    approver,
                    &actor,
                    &parsed.collection,
                    HookEvent::BeforeUpdate,
                    Some(&parsed.id),
                    Some(&before_json),
                    next_json,
                    &changed_fields,
                )
                .await?;
                if let Some(hook_patch) = outcome.combined_patch {
                    homestead_core::merge::apply(patch, &hook_patch);
                }
            }
            ProposalChange::RecordDelete {
                path,
                base_etag,
                force: _,
            } => {
                let parsed = homestead_core::paths::parse_resource_path(path)?;
                let rec = hub.store.get_by_path(&parsed.full_path())?;
                if !force {
                    if let Some(expected) = base_etag.as_deref() {
                        if rec.etag() != expected {
                            return Err(ApiError(Error::FailedPrecondition(format!(
                                "{path} changed since proposal was created (expected {expected}, got {})",
                                rec.etag()
                            ))));
                        }
                    }
                }
                let before_json = rec.to_json();
                let _ = crate::hooks_runtime::run_approval_recheck_hooks(
                    hub,
                    approver,
                    &actor,
                    &parsed.collection,
                    HookEvent::BeforeDelete,
                    Some(&parsed.id),
                    Some(&before_json),
                    before_json.clone(),
                    &[],
                )
                .await?;
            }
            _ => {}
        }
    }
    Ok(())
}

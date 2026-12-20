//! HTTP handlers for AEP-151 Long-Running Operations (`/v1/operations*`)
//! and Human-in-the-Loop Proposals (`/v1/proposals*`).

use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use homestead_core::{
    AppliedChange, ApproveProposalOptions, CreateProposalInput, Error, Operation, Principal,
    ProposalChange,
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
    max_page_size: Option<i64>,
}

pub async fn list_proposals(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListProposalsQuery>,
) -> ApiResult {
    let results = hub.store.list_proposals(
        &who,
        q.status.as_deref(),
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
    let (prop, op) = hub.store.create_proposal(
        &who,
        &actor,
        CreateProposalInput {
            title: req.title,
            reason: req.reason,
            policy_reason: String::new(),
            derived_from: req.derived_from,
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

pub async fn proposal_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST proposals/{id_method} needs a method, such as :approve or :reject"
        ))));
    };
    let val = parse_json(&body)?;
    match method {
        "approve" => {
            let opts: ApproveProposalOptions = serde_json::from_value(val).map_err(|e| {
                ApiError(Error::invalid(format!("approve body isn't valid: {e}")))
            })?;
            let (prop, op, applied) = hub.store.approve_proposal(&who, id, opts)?;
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
                        trigger_depth: 0,
                    },
                );
                #[cfg(feature = "apps")]
                hub.runtime
                    .record_changed_at_depth(hub, op, resource, approver, 0);
            }
            AppliedChange::SchemaChanged => {
                schema_changed = true;
            }
            AppliedChange::LinkOrBlob => {}
        }
    }
    if schema_changed {
        hub.extensions.notify_schema_observers(hub);
        if hub.edition().has_apps() {
            crate::pages::refresh_all_app_ide_files(hub);
        }
    }
}

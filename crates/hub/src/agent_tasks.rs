//! HTTP endpoints for the Agent Task Queue.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | List | `GET /v1/agent-tasks?state=` | admins & connected build agents |
//! | Create | `POST /v1/agent-tasks` | admins & members |
//! | Dismiss | `POST /v1/agent-tasks/{id}:dismiss` | admins |

use axum::extract::{Path, Query, State};
use homestead_core::{Error, Principal, Role};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState};

#[derive(Deserialize)]
pub struct ListQuery {
    state: Option<String>,
}

fn can_read_agent_tasks(who: &Principal) -> bool {
    who.is_admin()
        || matches!(
            who,
            Principal::App {
                scopes,
                person: None,
                ..
            } if scopes.iter().any(|s| s == "proposals:write")
        )
}

/// `GET /v1/agent-tasks?state=`
pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    if !can_read_agent_tasks(&who) {
        return Err(ApiError(Error::PermissionDenied(
            "only admins and connected build agents can list agent tasks".into(),
        )));
    }
    let state = q
        .state
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let tasks = hub.store.agent_tasks(state)?;
    ok_json(json!({
        "agent_tasks": tasks,
        "results": tasks,
    }))
}

/// `POST /v1/agent-tasks`
pub async fn create(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    if !matches!(
        who,
        Principal::Person {
            role: Role::Admin | Role::Member,
            ..
        }
    ) {
        return Err(ApiError(Error::PermissionDenied(
            "only admins and family members can queue agent tasks".into(),
        )));
    }
    let body = crate::parse_json(&body)?;
    let kind = body
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("kind is required")))?;
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("title is required")))?;
    let detail = match body.get("detail") {
        None | Some(Value::Null) => "",
        Some(v) => v
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("detail must be a string")))?,
    };
    let context = body.get("context").cloned().unwrap_or_else(|| json!({}));
    let task = hub
        .store
        .create_agent_task(kind, title, detail, context, &who.path())?;
    hub.store
        .log_auth(&who.path(), "agent_task.create", &task.path)?;
    ok_json(task)
}

/// `POST /v1/agent-tasks/{id}:dismiss`, `:run`, or `:mcpGrant`
pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: axum::http::HeaderMap,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    match id_method.split_once(':') {
        Some((id, "dismiss")) => {
            let task = hub.store.dismiss_agent_task(id, &who.path())?;
            hub.store
                .log_auth(&who.path(), "agent_task.dismiss", &task.path)?;
            ok_json(task)
        }
        Some((id, "run")) => crate::harnesses::start_task_run(hub, who, headers, id, &body).await,
        Some((id, "mcpGrant")) => {
            crate::harnesses::issue_task_mcp_grant(&hub, &who, &headers, id).await
        }
        _ => Err(ApiError(Error::NotFound(format!(
            "no method at agent-tasks/{id_method}"
        )))),
    }
}

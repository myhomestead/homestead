//! Access-control APIs: household groups, fine-grained grants, effective
//! permissions, and per-collection `member_default` settings.
//!
//! | What | Route |
//! | --- | --- |
//! | Groups | `GET/POST /v1/groups`, `GET/PATCH/DELETE /v1/groups/{id}`, `POST /v1/groups/{id}:addMember`, `POST /v1/groups/{id}:removeMember` |
//! | Grants | `GET/POST /v1/grants`, `GET/PATCH/DELETE /v1/grants/{id}` |
//! | Effective permissions | `GET /v1/permissions` |
//! | Collection access default | `GET/PATCH /v1/types/{collection}` |

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use homestead_core::access::{Grant, GrantFilter, GrantPatch, MemberDefault, NewGrant};
use homestead_core::{Error, Principal};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

#[derive(Deserialize)]
pub struct IdQuery {
    id: Option<String>,
}

#[derive(Deserialize)]
pub struct CreateGrantQuery {
    #[serde(default)]
    upsert: bool,
}

#[derive(Deserialize)]
pub struct ListGrantsQuery {
    grantee: Option<String>,
    target: Option<String>,
    app: Option<String>,
    #[serde(default)]
    include_revoked: bool,
}

fn require_str<'a>(body: &'a Value, name: &str) -> Result<&'a str, ApiError> {
    body.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{name} is required"))))
}

fn canonicalize_grant_target(hub: &Hub, who: &Principal, target: &str) -> Result<String, ApiError> {
    let Principal::App { id: app_id, .. } = who else {
        return Ok(target.to_string());
    };
    let Some((prefix, rest)) = target.split_once('/') else {
        return Ok(target.to_string());
    };
    if prefix == "apps" {
        return Ok(target.to_string());
    }
    if prefix == "collections" {
        if let Some(b) = hub.store.resolve_binding(app_id, rest, None)? {
            return Ok(format!("collections/{}", b.target_collection));
        }
        return Ok(target.to_string());
    }
    if let Some(b) = hub.store.resolve_binding(app_id, prefix, None)? {
        return Ok(format!("{}/{rest}", b.target_collection));
    }
    Ok(target.to_string())
}

fn project_grant_for_principal(hub: &Hub, who: &Principal, mut grant: Grant) -> Result<Grant, ApiError> {
    let Principal::App { id: app_id, .. } = who else {
        return Ok(grant);
    };
    let bindings = hub.store.active_bindings_for_app(app_id, None)?;
    if bindings.is_empty() {
        return Ok(grant);
    }
    if let Some((prefix, rest)) = grant.target.split_once('/') {
        if prefix == "collections" {
            if let Some(b) = bindings.iter().find(|b| b.target_collection == rest) {
                grant.target = format!("collections/{}", b.app_collection);
            }
        } else if prefix != "apps" {
            if let Some(b) = bindings.iter().find(|b| b.target_collection == prefix) {
                grant.target = format!("{}/{rest}", b.app_collection);
            }
        }
    }
    Ok(grant)
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

pub async fn list_groups(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    hub.store.authorize_groups(&who, false)?;
    ok_json(json!({ "results": hub.store.groups()? }))
}

pub async fn create_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<IdQuery>,
    body: axum::body::Bytes,
) -> ApiResult {
    hub.store.authorize_groups(&who, true)?;
    let body = crate::parse_json(&body)?;
    let display_name = require_str(&body, "display_name")?;
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let members: Vec<String> = match body.get("members") {
        None | Some(Value::Null) => Vec::new(),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| ApiError(Error::invalid("members must be a list of people/<id> strings")))?,
    };
    let group = hub.store.create_group(
        q.id.as_deref(),
        display_name,
        description,
        &members,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    hub.store
        .log_auth(&who.path(), "group.create", &group.path)?;
    ok_json(group)
}

pub async fn get_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    hub.store.authorize_groups(&who, false)?;
    ok_json(hub.store.group(&id)?)
}

pub async fn update_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    hub.store.authorize_groups(&who, true)?;
    let body = crate::parse_json(&body)?;
    let display_name = match body.get("display_name") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(ApiError(Error::invalid("display_name must be a string"))),
    };
    let description = match body.get("description") {
        None => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err(ApiError(Error::invalid("description must be a string"))),
    };
    let members: Option<Vec<String>> = match body.get("members") {
        None => None,
        Some(v) => Some(serde_json::from_value(v.clone()).map_err(|_| {
            ApiError(Error::invalid(
                "members must be a list of people/<id> strings",
            ))
        })?),
    };
    let group = hub.store.update_group(
        &id,
        display_name,
        description,
        members.as_deref(),
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    hub.store
        .log_auth(&who.path(), "group.update", &group.path)?;
    ok_json(group)
}

pub async fn delete_group(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    hub.store.authorize_groups(&who, true)?;
    hub.store
        .delete_group(&id, &who.path(), who.acting_person().as_deref())?;
    hub.store
        .log_auth(&who.path(), "group.delete", &format!("groups/{id}"))?;
    ok_json(json!({}))
}

/// `POST /v1/groups/{id}:addMember` and `POST /v1/groups/{id}:removeMember`.
pub async fn group_method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    hub.store.authorize_groups(&who, true)?;
    let body = crate::parse_json(&body)?;
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::invalid(format!(
            "POST groups/{id_method} needs a method, such as :addMember or :removeMember"
        ))));
    };
    let person = require_str(&body, "person")?;
    match method {
        "addMember" => {
            let group = hub.store.add_group_member(
                id,
                person,
                &who.path(),
                who.acting_person().as_deref(),
            )?;
            hub.store
                .log_auth(&who.path(), "group.add_member", &format!("groups/{id} {person}"))?;
            ok_json(group)
        }
        "removeMember" => {
            let group = hub.store.remove_group_member(
                id,
                person,
                &who.path(),
                who.acting_person().as_deref(),
            )?;
            hub.store.log_auth(
                &who.path(),
                "group.remove_member",
                &format!("groups/{id} {person}"),
            )?;
            ok_json(group)
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\" on groups"
        )))),
    }
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

pub async fn list_grants(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListGrantsQuery>,
) -> ApiResult {
    let target = match q.target.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(t) => Some(canonicalize_grant_target(&hub, &who, t)?),
        None => None,
    };
    let filter = GrantFilter {
        grantee: q.grantee.filter(|s| !s.trim().is_empty()),
        target,
        app_id: q.app.filter(|s| !s.trim().is_empty()),
        include_revoked: q.include_revoked,
    };
    let scoped = hub.store.authorize_grant_list(&who, &filter)?;
    let grants = hub.store.grants(&scoped)?;
    let mut results = Vec::with_capacity(grants.len());
    for g in grants {
        results.push(project_grant_for_principal(&hub, &who, g)?);
    }
    ok_json(json!({ "results": results }))
}

pub async fn create_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<CreateGrantQuery>,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    let upsert = q.upsert
        || body
            .get("upsert")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let mut input: NewGrant = serde_json::from_value(body)
        .map_err(|e| ApiError(Error::invalid(format!("grant body isn't valid: {e}"))))?;
    if input.app.is_none() {
        if let Principal::App { id, .. } = &who {
            input.app = Some(format!("apps/{id}"));
        }
    }
    input.target = canonicalize_grant_target(&hub, &who, &input.target)?;
    hub.store.authorize_grant_management(
        &who,
        &input.target,
        input.app.as_deref(),
        Some(&input.role),
        Some(&input.capabilities),
    )?;
    let granted_by = who.acting_person().unwrap_or_else(|| who.path());
    let grant = if upsert {
        hub.store.upsert_grant(input, &granted_by, &who.path())?
    } else {
        hub.store.create_grant(input, &granted_by, &who.path())?
    };
    hub.store.log_auth(
        &who.path(),
        "grant.create",
        &format!("{} {} -> {} ({})", grant.path, grant.grantee, grant.target, grant.role),
    )?;
    ok_json(project_grant_for_principal(&hub, &who, grant)?)
}

pub async fn get_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let grant = hub.store.grant(&id)?;
    let allowed = if who.is_admin()
        || hub
            .store
            .authorize_grant_management(&who, &grant.target, grant.app.as_deref(), None, None)
            .is_ok()
    {
        true
    } else if let Some(person) = who.acting_person() {
        if grant.grantee == person {
            true
        } else {
            hub.store
                .person_groups(&person)?
                .iter()
                .any(|g| g.path == grant.grantee)
        }
    } else {
        false
    };
    if !allowed {
        return Err(ApiError(Error::NotFound(format!("grants/{id} not found"))));
    }
    ok_json(project_grant_for_principal(&hub, &who, grant)?)
}

pub async fn update_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let current = hub.store.grant(&id)?;
    let body = crate::parse_json(&body)?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(Error::invalid("grant patch must be a JSON object")))?;

    let role = match obj.get("role") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ApiError(Error::invalid("role must be a string"))),
    };
    let capabilities: Option<BTreeMap<String, Option<bool>>> = match obj.get("capabilities") {
        None => None,
        Some(Value::Object(map)) => {
            let mut parsed = BTreeMap::new();
            for (k, v) in map {
                match v {
                    Value::Bool(b) => {
                        parsed.insert(k.clone(), Some(*b));
                    }
                    Value::Null => {
                        parsed.insert(k.clone(), None);
                    }
                    _ => {
                        return Err(ApiError(Error::invalid(format!(
                            "capabilities.{k} must be a boolean or null"
                        ))));
                    }
                }
            }
            Some(parsed)
        }
        Some(_) => return Err(ApiError(Error::invalid("capabilities must be a JSON object"))),
    };
    let expire_time: Option<Option<String>> = match obj.get("expire_time") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(s)) if s.trim().is_empty() => Some(None),
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(_) => {
            return Err(ApiError(Error::invalid(
                "expire_time must be an RFC 3339 timestamp string or null",
            )));
        }
    };

    let proposed_role = role.clone().unwrap_or_else(|| current.role.clone());
    let mut proposed_caps = current.capabilities.clone();
    if let Some(ref cap_patch) = capabilities {
        for (k, v) in cap_patch {
            match v {
                Some(b) => {
                    proposed_caps.insert(k.clone(), *b);
                }
                None => {
                    proposed_caps.remove(k);
                }
            }
        }
    }
    hub.store.authorize_grant_management(
        &who,
        &current.target,
        current.app.as_deref(),
        Some(&proposed_role),
        Some(&proposed_caps),
    )?;
    let patch = GrantPatch {
        role,
        capabilities,
        expire_time,
    };
    let updated =
        hub.store
            .update_grant(&id, patch, &who.path(), who.acting_person().as_deref())?;
    hub.store.log_auth(
        &who.path(),
        "grant.update",
        &format!("{} {} -> {} ({})", updated.path, updated.grantee, updated.target, updated.role),
    )?;
    ok_json(project_grant_for_principal(&hub, &who, updated)?)
}

pub async fn revoke_grant(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let current = hub.store.grant(&id)?;
    hub.store.authorize_grant_management(
        &who,
        &current.target,
        current.app.as_deref(),
        None,
        None,
    )?;
    hub.store
        .revoke_grant(&id, &who.path(), who.acting_person().as_deref())?;
    hub.store.log_auth(
        &who.path(),
        "grant.revoke",
        &format!("{} {} -> {}", current.path, current.grantee, current.target),
    )?;
    ok_json(json!({}))
}

// ---------------------------------------------------------------------------
// Effective permissions & collection member_default
// ---------------------------------------------------------------------------

pub async fn get_permissions(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
) -> ApiResult {
    let schema_ver = crate::schema_version(&headers)?;
    ok_json(hub.store.effective_permissions(&who, schema_ver)?)
}

pub async fn get_type(
    State(hub): State<AppState>,
    Auth(_): Auth,
    Path(collection): Path<String>,
) -> ApiResult {
    let spec = hub.store.collection(&collection)?;
    let member_default = hub.store.collection_member_default(&collection)?;
    let mut val =
        serde_json::to_value(spec).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    val["member_default"] = json!(member_default);
    ok_json(val)
}

pub async fn update_type(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(collection): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let md_raw = require_str(&body, "member_default")?;
    let md = MemberDefault::parse(md_raw)?;
    let updated = hub.store.set_collection_member_default(
        &collection,
        md,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    hub.store.log_auth(
        &who.path(),
        "type.update_member_default",
        &format!("types/{collection} -> {}", updated.as_str()),
    )?;
    let spec = hub.store.collection(&collection)?;
    let mut val =
        serde_json::to_value(spec).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    val["member_default"] = json!(updated);
    ok_json(val)
}

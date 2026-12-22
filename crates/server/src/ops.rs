//! Record operations with permission checks, shared by the HTTP API and the
//! app runtime so both enforce the same rules. Writes also fire triggers.

use homestead_core::access::{app_allows_record_verb, RecordVerb, VisibilityFilter};
use homestead_core::{
    Access, ActorContext, CreateProposalInput, Decision, Error, ListParams, ListResult, Principal,
    ProposalChange, Resource, Result, Revision,
};
use serde_json::Value;

use crate::proposals::MutationOutcome;
use crate::Hub;

fn check_app_scope(who: &Principal, collection: &str, verb: RecordVerb) -> Result<()> {
    match who {
        Principal::App { scopes, .. } => {
            if !app_allows_record_verb(scopes, collection, verb) {
                let word = match verb {
                    RecordVerb::Read => "read",
                    RecordVerb::Extend => "extend",
                    _ => "write",
                };
                return Err(Error::PermissionDenied(format!(
                    "{} can't {word} {collection}",
                    who.path()
                )));
            }
            Ok(())
        }
        Principal::Superuser { .. } | Principal::User { .. } => Ok(()),
    }
}

fn access_to_verb(access: Access) -> RecordVerb {
    match access {
        Access::Read => RecordVerb::Read,
        Access::Extend => RecordVerb::Extend,
        Access::Write => RecordVerb::Update,
    }
}

fn decision_to_result(who: &Principal, collection: &str, d: Decision) -> Result<()> {
    match d {
        Decision::Allow => Ok(()),
        Decision::RequireProposal { reason } => {
            Err(Error::PermissionDenied(format!("proposal required: {reason}")))
        }
        Decision::Deny { reason } => Err(Error::PermissionDenied(format!(
            "{} can't access {collection}: {reason}",
            who.path()
        ))),
    }
}

fn visible_raw(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    verb: RecordVerb,
) -> Result<Resource> {
    visible_raw_by_path_with_actor(hub, who, None, &format!("{collection}/{id}"), verb, None)
}

fn visible_raw_by_path(
    hub: &Hub,
    who: &Principal,
    path: &str,
    verb: RecordVerb,
) -> Result<Resource> {
    visible_raw_by_path_with_actor(hub, who, None, path, verb, None)
}

fn visible_raw_by_path_decision(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    verb: RecordVerb,
    input: Option<&Value>,
) -> Result<(Resource, Decision)> {
    let parsed = homestead_core::paths::parse_resource_path(path)?;
    let collection = parsed.collection.as_str();
    let canonical = parsed.full_path();
    check_app_scope(who, collection, RecordVerb::Read)?;
    let res = hub.store.get_by_path(&canonical)?;
    let read_decision = hub.store.evaluate_record_policy(
        who,
        actor_override,
        collection,
        collection,
        &res,
        RecordVerb::Read,
        None,
    )?;
    if !read_decision.is_allow() {
        return Err(Error::NotFound(format!("{canonical} not found")));
    }
    if verb == RecordVerb::Read {
        return Ok((res, Decision::Allow));
    }
    let verb_decision = hub.store.evaluate_record_policy(
        who,
        actor_override,
        collection,
        collection,
        &res,
        verb,
        input,
    )?;
    Ok((res, verb_decision))
}

fn visible_raw_by_path_with_actor(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    verb: RecordVerb,
    input: Option<&Value>,
) -> Result<Resource> {
    let (res, decision) =
        visible_raw_by_path_decision(hub, who, actor_override, path, verb, input)?;
    decision_to_result(who, &res.collection, decision)?;
    Ok(res)
}

/// Checks whether a concrete `parent_path` exists and is live (and visible to `who`,
/// or `who` holds an explicit grant on `{parent_path}/{child_segment}` / `child_collection`).
/// Returns the parent [`Resource`] on success or `404 NotFound` so private parent existence does not leak.
fn check_live_parent_for_child(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    child_collection: &str,
    parent_path: &str,
) -> Result<Resource> {
    let parsed_parent = homestead_core::paths::parse_resource_path(parent_path)?;
    let canonical_parent = parsed_parent.full_path();
    let parent_rec = hub
        .store
        .get_by_path(&canonical_parent)
        .map_err(|_| Error::NotFound(format!("{canonical_parent} not found")))?;
    if parent_rec.delete_time.is_some() {
        return Err(Error::NotFound(format!("{canonical_parent} not found")));
    }
    if who.is_admin() {
        return Ok(parent_rec);
    }
    // Check parent visibility using `child_collection` as the app-scope check collection
    // so least-privilege apps with `projects/tasks:read` (without `projects:read`) can
    // still access children of a parent their acting user/household owns.
    let parent_read = hub.store.evaluate_record_policy(
        who,
        actor_override,
        &parent_rec.collection,
        child_collection,
        &parent_rec,
        RecordVerb::Read,
        None,
    )?;
    if parent_read.is_allow() {
        return Ok(parent_rec);
    }
    // Also allow if the caller has an explicit grant targeting the parent-scoped subcollection
    // (e.g., `projects/p1/tasks`) or a descendant record under `parent_path`.
    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub.store.actor_context(who)?,
    };
    let leaf = homestead_core::paths::collection_segment(child_collection);
    let subcoll_resource = format!("{canonical_parent}/{leaf}");
    let grants = hub
        .store
        .list_grants(who, &actor, None, None, None)
        .unwrap_or_default();
    let prefix = format!("{canonical_parent}/");
    let has_scoped_grant = grants.iter().any(|g| {
        g.effect != homestead_core::GrantEffect::Deny
            && (g.resource == canonical_parent
                || g.resource == subcoll_resource
                || g.resource.starts_with(&prefix))
    });
    if has_scoped_grant {
        return Ok(parent_rec);
    }
    Err(Error::NotFound(format!("{canonical_parent} not found")))
}

/// Reads a record the caller may use. Records owned by someone the caller
/// can't see answer "not found", so their existence doesn't leak.
pub fn visible(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource> {
    visible_by_path_with_actor(hub, who, None, &format!("{collection}/{id}"), access)
}

pub fn visible_by_path(
    hub: &Hub,
    who: &Principal,
    path: &str,
    access: Access,
) -> Result<Resource> {
    visible_by_path_with_actor(hub, who, None, path, access)
}

pub fn visible_with_actor(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource> {
    visible_by_path_with_actor(
        hub,
        who,
        actor_override,
        &format!("{collection}/{id}"),
        access,
    )
}

pub fn visible_by_path_with_actor(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    access: Access,
) -> Result<Resource> {
    let raw = visible_raw_by_path_with_actor(
        hub,
        who,
        actor_override,
        path,
        access_to_verb(access),
        None,
    )?;
    if access == Access::Read {
        note(hub, who, &raw.collection, false);
        let redacted =
            hub.store
                .redact_resource_for_actor(who, actor_override, &raw.collection, &raw)?;
        return Ok(redacted);
    }
    Ok(raw)
}

pub fn visible_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
    _schema_version: Option<u32>,
) -> Result<Resource> {
    visible_by_path_with_actor(hub, who, None, &format!("{collection}/{id}"), access)
}

pub fn visible_by_path_with_version(
    hub: &Hub,
    who: &Principal,
    path: &str,
    access: Access,
    _schema_version: Option<u32>,
) -> Result<Resource> {
    visible_by_path_with_actor(hub, who, None, path, access)
}

/// Counts what apps and agents read and change, for the access log.
pub fn note(hub: &Hub, who: &Principal, collection: &str, write: bool) {
    let name = match who {
        Principal::App {
            id,
            user: Some(u),
            ..
        } => format!("apps/{id} for {}", u.path),
        Principal::App { id, .. } => format!("apps/{id}"),
        Principal::Superuser { .. } | Principal::User { .. } => return,
    };
    let _ = hub.store.log_access(&name, collection, write);
}

pub fn list(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    params: ListParams,
) -> Result<ListResult> {
    list_with_actor(hub, who, None, collection, params)
}

pub fn list_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    params: ListParams,
    _schema_version: Option<u32>,
) -> Result<ListResult> {
    list_with_actor(hub, who, None, collection, params)
}

pub fn list_with_actor(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    mut params: ListParams,
) -> Result<ListResult> {
    check_app_scope(who, collection, RecordVerb::Read)?;
    let coll = hub.store.collection(collection)?;
    // Validate parent query against collection nesting and enforce parent visibility on concrete parents.
    match (&coll.parent, &params.parent) {
        (Some(expected_parent), Some(homestead_core::paths::ParentQuery::Exact(parent_path))) => {
            homestead_core::paths::validate_parent_for_collection(
                parent_path,
                Some(expected_parent.as_str()),
            )?;
            check_live_parent_for_child(hub, who, actor_override, collection, parent_path)?;
        }
        (Some(_), Some(homestead_core::paths::ParentQuery::Wildcard { .. })) => {}
        (Some(_), None) => {
            // Default to wildcard across all parents when called without an explicit parent
            // (e.g. from MCP or internal callers listing a nested collection by key).
        }
        (None, Some(homestead_core::paths::ParentQuery::Exact(p))) if p.is_empty() => {}
        (None, None) => {}
        (None, Some(_)) => {
            return Err(Error::invalid(format!(
                "top-level collection \"{collection}\" does not take a parent"
            )));
        }
    }
    let vis = hub
        .store
        .list_visibility_filter_with_actor(who, actor_override, collection, collection)?;
    if vis == VisibilityFilter::None {
        note(hub, who, collection, false);
        return Ok(ListResult {
            results: Vec::new(),
            next_page_token: None,
        });
    }
    note(hub, who, collection, false);
    params.owners = if matches!(vis, VisibilityFilter::All) {
        who.visible_owners()
    } else {
        None
    };
    params.visibility = vis;
    let search_q = params
        .search
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let search_mode = params
        .search_mode
        .as_deref()
        .unwrap_or("auto")
        .to_ascii_lowercase();

    let mut res = hub.store.list(collection, &params)?;
    // Hybrid semantic + FTS5 Reciprocal Rank Fusion when `embed` tier is active
    // and no explicit CEL filter or pagination cursor would be bypassed.
    if let Some(ref query) = search_q {
        if params.filter.is_none()
            && params.page_token.is_none()
            && matches!(search_mode.as_str(), "auto" | "hybrid" | "semantic")
        {
            let page_cap = params
                .max_page_size
                .unwrap_or(homestead_core::store::DEFAULT_PAGE_SIZE)
                .clamp(1, homestead_core::store::MAX_PAGE_SIZE) as usize;
            if let Ok((model_id, qvec)) = crate::ai::AiService::embed_text(hub, who, query) {
                if let Ok(sem_hits) = hub.store.semantic_search(
                    collection,
                    params.owners.as_deref(),
                    &model_id,
                    &qvec,
                    50,
                ) {
                    if !sem_hits.is_empty() {
                        let fts_paths: Vec<String> = if search_mode == "semantic" {
                            Vec::new()
                        } else {
                            res.results.iter().map(Resource::path).collect()
                        };
                        let sem_paths: Vec<String> =
                            sem_hits.into_iter().map(|(p, _)| p).collect();
                        let fused = homestead_core::store::rrf_fuse(&fts_paths, &sem_paths);
                        let mut by_path: std::collections::HashMap<String, Resource> = res
                            .results
                            .into_iter()
                            .map(|r| (r.path(), r))
                            .collect();
                        let mut merged = Vec::with_capacity(fused.len().min(page_cap));
                        for path in fused {
                            if merged.len() >= page_cap {
                                break;
                            }
                            if let Some(existing) = by_path.remove(&path) {
                                merged.push(existing);
                            } else if let Ok(rec) = hub.store.get_by_path(&path) {
                                let parent_ok = match &params.parent {
                                    Some(pq) => pq.matches_parent(&rec.parent),
                                    None => true,
                                };
                                let allowed = parent_ok
                                    && rec.delete_time.is_none()
                                    && hub
                                        .store
                                        .authorize_record_with_actor(
                                            who,
                                            actor_override,
                                            &rec.collection,
                                            &rec.collection,
                                            &rec,
                                            RecordVerb::Read,
                                        )
                                        .unwrap_or(false);
                                if allowed {
                                    let redacted = hub
                                        .store
                                        .redact_resource_for_actor(
                                            who,
                                            actor_override,
                                            &rec.collection,
                                            &rec,
                                        )
                                        .unwrap_or(rec);
                                    merged.push(redacted);
                                }
                            }
                        }
                        res.results = merged;
                    }
                }
            }
        }
    }

    Ok(res)
}

pub fn create(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: Option<&str>,
    body: Value,
) -> Result<Resource> {
    create_with_version_and_depth(hub, who, collection, id, body, None, 0)
}

pub fn create_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: Option<&str>,
    body: Value,
    schema_version: Option<u32>,
) -> Result<Resource> {
    create_with_version_and_depth(hub, who, collection, id, body, schema_version, 0)
}

pub fn create_with_actor(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    id: Option<&str>,
    body: Value,
) -> Result<Resource> {
    create_inner(hub, who, Some(actor), collection, id, body, None, 0)
}

pub async fn create_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: Option<&str>,
    body: Value,
) -> Result<MutationOutcome<Resource>> {
    create_in_parent_or_propose(hub, who, actor_override, collection, "", id, body).await
}

#[allow(clippy::too_many_arguments)]
pub async fn create_in_parent_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    parent: &str,
    id: Option<&str>,
    body: Value,
) -> Result<MutationOutcome<Resource>> {
    if !body.is_object() {
        return Err(Error::invalid("create body must be a JSON object"));
    }
    let coll = hub.store.collection(collection)?;
    homestead_core::paths::validate_parent_for_collection(parent, coll.parent.as_deref())?;
    let inherited_owner = if !parent.is_empty() {
        let parent_rec = check_live_parent_for_child(hub, who, actor_override, collection, parent)?;
        parent_rec.owner
    } else {
        "household".to_string()
    };
    let owner = body
        .get("owner")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or(inherited_owner);
    who.check_ext(&body)?;
    let decision = hub.store.evaluate_create_policy_in_parent(
        who,
        actor_override,
        collection,
        collection,
        parent,
        &owner,
        &body,
    )?;
    if let Decision::Deny { reason } = decision {
        return Err(Error::PermissionDenied(format!(
            "{} can't access {collection}: {reason}",
            who.path()
        )));
    }

    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub.store.actor_context(who)?,
    };
    let initial_changed: Vec<String> = body
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let mut hook_next = body;
    if !parent.is_empty() {
        if let Some(obj) = hook_next.as_object_mut() {
            obj.insert("parent".into(), Value::String(parent.to_string()));
        }
    }
    let hook_out = crate::hooks_runtime::run_before_hooks(
        hub,
        who,
        &actor,
        collection,
        homestead_core::HookEvent::BeforeCreate,
        id,
        None,
        hook_next,
        &initial_changed,
    )
    .await?;
    let mut final_body = hook_out.next;
    if let Some(obj) = final_body.as_object_mut() {
        obj.remove("parent");
    }
    let changed_fields: Vec<String> = final_body
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();

    let proposal_gate = match (decision, hook_out.require_proposal) {
        (Decision::RequireProposal { reason }, _) => Some((String::new(), reason)),
        (_, Some((title, reason))) => Some((title.unwrap_or_default(), reason)),
        _ => None,
    };

    if let Some((title, policy_reason)) = proposal_gate {
        // Validate the final (possibly hook-mutated) payload before staging the proposal.
        hub.store
            .validate_create_body_in_parent(collection, parent, final_body.clone())?;
        let (_, op) = hub.store.create_proposal(
            who,
            &actor,
            CreateProposalInput {
                title,
                reason: String::new(),
                policy_reason,
                derived_from: Vec::new(),
                changes: vec![ProposalChange::RecordCreate {
                    collection: collection.to_string(),
                    parent: (!parent.is_empty()).then(|| parent.to_string()),
                    id: id.map(str::to_string),
                    body: final_body,
                }],
                unwrap_single: true,
            },
        )?;
        return Ok(MutationOutcome::Pending(op));
    }

    let outbox_ctx = homestead_core::OutboxEventContext::from_actor(actor.clone(), changed_fields);
    let (res, _) = hub.store.create_in_parent_as_with_outbox(
        collection,
        parent,
        id,
        final_body,
        &who.path(),
        who.acting_person().as_deref(),
        Some(&outbox_ctx),
    )?;
    note(hub, who, collection, true);
    maybe_index_embedding(hub, who, &res);
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "create",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth: 0,
        },
    );
    Ok(MutationOutcome::Immediate(res))
}

pub fn create_with_version_and_depth(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: Option<&str>,
    body: Value,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    create_in_parent_inner(
        hub,
        who,
        None,
        collection,
        "",
        id,
        body,
        schema_version,
        trigger_depth,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_inner(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: Option<&str>,
    body: Value,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    create_in_parent_inner(
        hub,
        who,
        actor_override,
        collection,
        "",
        id,
        body,
        schema_version,
        trigger_depth,
    )
}

#[allow(clippy::too_many_arguments)]
fn create_in_parent_inner(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    parent: &str,
    id: Option<&str>,
    body: Value,
    _schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    let coll = hub.store.collection(collection)?;
    homestead_core::paths::validate_parent_for_collection(parent, coll.parent.as_deref())?;
    let inherited_owner = if !parent.is_empty() {
        check_live_parent_for_child(hub, who, actor_override, collection, parent)?.owner
    } else {
        "household".to_string()
    };
    let owner = body
        .get("owner")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or(inherited_owner);
    who.check_ext(&body)?;
    let decision = hub.store.evaluate_create_policy_in_parent(
        who,
        actor_override,
        collection,
        collection,
        parent,
        &owner,
        &body,
    )?;
    decision_to_result(who, collection, decision)?;
    let res = hub.store.create_in_parent_as(
        collection,
        parent,
        id,
        body,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, collection, true);
    maybe_index_embedding(hub, who, &res);
    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub
            .store
            .actor_context(who)
            .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(who, false)),
    };
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "create",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth,
        },
    );
    Ok(res)
}

fn embedding_text_for(res: &Resource) -> String {
    let mut parts = Vec::new();
    for key in [
        "title",
        "name",
        "merchant_or_org",
        "doc_type",
        "custom_type",
        "summary",
        "notes",
        "description",
        "extracted_text",
    ] {
        if let Some(s) = res.data.get(key).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                parts.push(t.to_string());
            }
        }
    }
    if let Some(tags) = res.data.get("tags").and_then(Value::as_array) {
        let joined: Vec<&str> = tags.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            parts.push(joined.join(" "));
        }
    }
    let combined = parts.join("\n");
    if combined.len() > 8000 {
        combined.chars().take(8000).collect()
    } else {
        combined
    }
}

pub(crate) fn maybe_index_embedding_pub(hub: &Hub, who: &Principal, res: &Resource) {
    maybe_index_embedding(hub, who, res);
}

fn maybe_index_embedding(hub: &Hub, who: &Principal, res: &Resource) {
    let text = embedding_text_for(res);
    if text.is_empty() {
        return;
    }
    if let Ok((model_id, vec)) = crate::ai::AiService::embed_text(hub, who, &text) {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(text.as_bytes());
        let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let _ = hub.store.upsert_record_embedding(
            &res.path(),
            &res.collection,
            &res.owner,
            &model_id,
            &hash,
            &vec,
        );
    }
}

pub fn update(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<Resource> {
    update_with_version_and_depth(hub, who, collection, id, patch, if_match, None, 0)
}

pub fn update_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Resource> {
    update_with_version_and_depth(hub, who, collection, id, patch, if_match, schema_version, 0)
}

pub fn update_with_actor(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<Resource> {
    update_by_path_inner(
        hub,
        who,
        Some(actor),
        &format!("{collection}/{id}"),
        patch,
        if_match,
        None,
        0,
    )
}

pub async fn update_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<MutationOutcome<Resource>> {
    update_by_path_or_propose(
        hub,
        who,
        actor_override,
        &format!("{collection}/{id}"),
        patch,
        if_match,
    )
    .await
}

pub async fn update_by_path_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<MutationOutcome<Resource>> {
    let only_ext = patch
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "ext"));
    let verb = if only_ext {
        RecordVerb::Extend
    } else {
        RecordVerb::Update
    };
    let (existing, decision) = visible_raw_by_path_decision(
        hub,
        who,
        actor_override,
        path,
        verb,
        Some(&patch),
    )?;
    let collection = existing.collection.as_str();
    let canonical = existing.path();
    who.check_ext(&patch)?;
    if let Decision::Deny { reason } = decision {
        return Err(Error::PermissionDenied(format!(
            "{} can't access {collection}: {reason}",
            who.path()
        )));
    }
    if !patch.is_object() {
        return Err(Error::invalid("an update must be a JSON object"));
    }

    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub.store.actor_context(who)?,
    };
    let before_snap = existing.to_json();
    let mut candidate_next = before_snap.clone();
    homestead_core::merge::apply(&mut candidate_next, &patch);
    let initial_changed: Vec<String> = patch
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();

    let hook_out = crate::hooks_runtime::run_before_hooks(
        hub,
        who,
        &actor,
        collection,
        homestead_core::HookEvent::BeforeUpdate,
        Some(&existing.id),
        Some(&before_snap),
        candidate_next,
        &initial_changed,
    )
    .await?;

    let mut final_patch = patch;
    if let Some(extra_patch) = hook_out.combined_patch {
        homestead_core::merge::apply(&mut final_patch, &extra_patch);
    }
    let changed_fields: Vec<String> = final_patch
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();

    let proposal_gate = match (decision, hook_out.require_proposal) {
        (Decision::RequireProposal { reason }, _) => Some((String::new(), reason)),
        (_, Some((title, reason))) => Some((title.unwrap_or_default(), reason)),
        _ => None,
    };

    if let Some((title, policy_reason)) = proposal_gate {
        hub.store
            .validate_update_patch(collection, &existing, &final_patch)?;
        let base_etag = if_match
            .map(str::to_string)
            .or_else(|| Some(existing.etag()));
        let (_, op) = hub.store.create_proposal(
            who,
            &actor,
            CreateProposalInput {
                title,
                reason: String::new(),
                policy_reason,
                derived_from: Vec::new(),
                changes: vec![ProposalChange::RecordUpdate {
                    path: canonical,
                    patch: final_patch,
                    base_etag,
                }],
                unwrap_single: true,
            },
        )?;
        return Ok(MutationOutcome::Pending(op));
    }

    let outbox_ctx = homestead_core::OutboxEventContext::from_actor(actor.clone(), changed_fields);
    let (res, _) = hub.store.update_by_path_as_with_outbox(
        &canonical,
        final_patch,
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
        Some(&outbox_ctx),
    )?;
    note(hub, who, collection, true);
    maybe_index_embedding(hub, who, &res);
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "update",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth: 0,
        },
    );
    Ok(MutationOutcome::Immediate(res))
}

#[allow(clippy::too_many_arguments)]
pub fn update_with_version_and_depth(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    update_by_path_inner(
        hub,
        who,
        None,
        &format!("{collection}/{id}"),
        patch,
        if_match,
        schema_version,
        trigger_depth,
    )
}

#[allow(clippy::too_many_arguments)]
fn update_by_path_inner(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    patch: Value,
    if_match: Option<&str>,
    _schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    // A patch that only touches `ext` needs just the `extend` level.
    let only_ext = patch
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "ext"));
    let verb = if only_ext {
        RecordVerb::Extend
    } else {
        RecordVerb::Update
    };
    let existing =
        visible_raw_by_path_with_actor(hub, who, actor_override, path, verb, Some(&patch))?;
    who.check_ext(&patch)?;
    let res = hub.store.update_by_path_as(
        &existing.path(),
        patch,
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, &res.collection, true);
    maybe_index_embedding(hub, who, &res);
    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub
            .store
            .actor_context(who)
            .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(who, false)),
    };
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "update",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth,
        },
    );
    Ok(res)
}

pub fn delete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    delete_with_version_and_depth(hub, who, collection, id, if_match, None, 0)
}

pub fn delete_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Resource> {
    delete_with_version_and_depth(hub, who, collection, id, if_match, schema_version, 0)
}

pub fn delete_with_actor(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    delete_by_path_inner(
        hub,
        who,
        Some(actor),
        &format!("{collection}/{id}"),
        if_match,
        false,
        None,
        0,
    )
}

pub async fn delete_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<MutationOutcome<Resource>> {
    delete_by_path_or_propose(
        hub,
        who,
        actor_override,
        &format!("{collection}/{id}"),
        if_match,
        false,
    )
    .await
}

pub async fn delete_by_path_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    if_match: Option<&str>,
    force: bool,
) -> Result<MutationOutcome<Resource>> {
    let (existing, decision) = visible_raw_by_path_decision(
        hub,
        who,
        actor_override,
        path,
        RecordVerb::Delete,
        None,
    )?;
    let collection = existing.collection.as_str();
    let canonical = existing.path();
    if let Decision::Deny { reason } = decision {
        return Err(Error::PermissionDenied(format!(
            "{} can't access {collection}: {reason}",
            who.path()
        )));
    }
    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub.store.actor_context(who)?,
    };
    let before_snap = existing.to_json();
    let hook_out = crate::hooks_runtime::run_before_hooks(
        hub,
        who,
        &actor,
        collection,
        homestead_core::HookEvent::BeforeDelete,
        Some(&existing.id),
        Some(&before_snap),
        before_snap.clone(),
        &[],
    )
    .await?;

    let proposal_gate = match (decision, hook_out.require_proposal) {
        (Decision::RequireProposal { reason }, _) => Some((String::new(), reason)),
        (_, Some((title, reason))) => Some((title.unwrap_or_default(), reason)),
        _ => None,
    };

    if let Some((title, policy_reason)) = proposal_gate {
        let base_etag = if_match
            .map(str::to_string)
            .or_else(|| Some(existing.etag()));
        let (_, op) = hub.store.create_proposal(
            who,
            &actor,
            CreateProposalInput {
                title,
                reason: String::new(),
                policy_reason,
                derived_from: Vec::new(),
                changes: vec![ProposalChange::RecordDelete {
                    path: canonical,
                    base_etag,
                    force,
                }],
                unwrap_single: true,
            },
        )?;
        return Ok(MutationOutcome::Pending(op));
    }

    let outbox_ctx = homestead_core::OutboxEventContext::from_actor(actor.clone(), Vec::new());
    let (res, _) = hub.store.delete_by_path_as_with_outbox(
        &canonical,
        if_match,
        force,
        &who.path(),
        who.acting_person().as_deref(),
        Some(&outbox_ctx),
    )?;
    note(hub, who, collection, true);
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "delete",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth: 0,
        },
    );
    Ok(MutationOutcome::Immediate(res))
}

pub fn undelete_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<MutationOutcome<Resource>> {
    undelete_by_path_or_propose(
        hub,
        who,
        actor_override,
        &format!("{collection}/{id}"),
        if_match,
    )
}

pub fn undelete_by_path_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    if_match: Option<&str>,
) -> Result<MutationOutcome<Resource>> {
    let (existing, decision) = visible_raw_by_path_decision(
        hub,
        who,
        actor_override,
        path,
        RecordVerb::Delete,
        None,
    )?;
    let collection = existing.collection.as_str();
    let canonical = existing.path();
    match decision {
        Decision::Allow => {
            let res = hub.store.undelete_by_path_as(
                &canonical,
                if_match,
                &who.path(),
                who.acting_person().as_deref(),
            )?;
            note(hub, who, collection, true);
            let actor = match actor_override {
                Some(a) => a.clone(),
                None => hub
                    .store
                    .actor_context(who)
                    .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(who, false)),
            };
            hub.extensions.fire_after_change(
                hub,
                crate::library::RecordEvent {
                    op: "create",
                    collection: res.collection.clone(),
                    record: res.clone(),
                    actor,
                    principal: who.clone(),
                    trigger_depth: 0,
                },
            );
            Ok(MutationOutcome::Immediate(res))
        }
        Decision::RequireProposal { reason } => {
            let actor = match actor_override {
                Some(a) => a.clone(),
                None => hub.store.actor_context(who)?,
            };
            let base_etag = if_match
                .map(str::to_string)
                .or_else(|| Some(existing.etag()));
            let (_, op) = hub.store.create_proposal(
                who,
                &actor,
                CreateProposalInput {
                    title: String::new(),
                    reason: String::new(),
                    policy_reason: reason,
                    derived_from: Vec::new(),
                    changes: vec![ProposalChange::RecordUndelete {
                        path: canonical,
                        base_etag,
                    }],
                    unwrap_single: true,
                },
            )?;
            Ok(MutationOutcome::Pending(op))
        }
        Decision::Deny { reason } => Err(Error::PermissionDenied(format!(
            "{} can't access {collection}: {reason}",
            who.path()
        ))),
    }
}

pub fn delete_with_version_and_depth(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    delete_by_path_inner(
        hub,
        who,
        None,
        &format!("{collection}/{id}"),
        if_match,
        false,
        schema_version,
        trigger_depth,
    )
}

#[allow(clippy::too_many_arguments)]
fn delete_by_path_inner(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    if_match: Option<&str>,
    force: bool,
    _schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    let existing =
        visible_raw_by_path_with_actor(hub, who, actor_override, path, RecordVerb::Delete, None)?;
    let (res, _) = hub.store.delete_by_path_as_with_outbox(
        &existing.path(),
        if_match,
        force,
        &who.path(),
        who.acting_person().as_deref(),
        None,
    )?;
    note(hub, who, &res.collection, true);
    let actor = match actor_override {
        Some(a) => a.clone(),
        None => hub
            .store
            .actor_context(who)
            .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(who, false)),
    };
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "delete",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth,
        },
    );
    Ok(res)
}

pub fn undelete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    undelete_with_version_and_depth(hub, who, collection, id, if_match, None, 0)
}

pub fn undelete_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Resource> {
    undelete_with_version_and_depth(hub, who, collection, id, if_match, schema_version, 0)
}

pub fn undelete_with_version_and_depth(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    _schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    let existing = visible_raw(hub, who, collection, id, RecordVerb::Delete)?;
    let res = hub.store.undelete_by_path_as(
        &existing.path(),
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, &res.collection, true);
    let actor = hub
        .store
        .actor_context(who)
        .unwrap_or_else(|_| homestead_core::ActorContext::from_principal(who, false));
    hub.extensions.fire_after_change(
        hub,
        crate::library::RecordEvent {
            op: "create",
            collection: res.collection.clone(),
            record: res.clone(),
            actor,
            principal: who.clone(),
            trigger_depth,
        },
    );
    Ok(res)
}

pub fn revisions_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    schema_version: Option<u32>,
) -> Result<Vec<Revision>> {
    revisions_by_path_with_version(hub, who, &format!("{collection}/{id}"), schema_version)
}

pub fn revisions_by_path_with_version(
    hub: &Hub,
    who: &Principal,
    path: &str,
    _schema_version: Option<u32>,
) -> Result<Vec<Revision>> {
    let rec = visible_raw_by_path(hub, who, path, RecordVerb::Read)?;
    note(hub, who, &rec.collection, false);
    let mut revisions = hub.store.revisions_by_path(&rec.path())?;
    for rev in &mut revisions {
        hub.store
            .redact_snapshot_for_actor(who, &rec.collection, &mut rev.snapshot)?;
    }
    Ok(revisions)
}

fn link_record_decision(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    collection: &str,
    record: Option<&Resource>,
) -> Result<Decision> {
    match record {
        Some(rec) => {
            let upd = hub.store.evaluate_record_policy(
                who,
                actor_override,
                collection,
                collection,
                rec,
                RecordVerb::Update,
                None,
            )?;
            let ext = hub.store.evaluate_record_policy(
                who,
                actor_override,
                collection,
                collection,
                rec,
                RecordVerb::Extend,
                None,
            )?;
            Ok(match (&upd, &ext) {
                (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
                (Decision::RequireProposal { .. }, _) => upd,
                (_, Decision::RequireProposal { .. }) => ext,
                _ => upd,
            })
        }
        None => {
            let ok = who.is_admin()
                || matches!(
                    who,
                    Principal::App {
                        scopes,
                        user: None,
                        ..
                    } if app_allows_record_verb(scopes, collection, RecordVerb::Update)
                        || app_allows_record_verb(scopes, collection, RecordVerb::Extend)
                );
            if ok {
                Ok(Decision::Allow)
            } else {
                Ok(Decision::deny("missing link write permission"))
            }
        }
    }
}

/// Creates a cross-record link immediately or stages a proposal (`202 Accepted`)
/// when scopes or collection rules require proposal approval.
pub fn link_create_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    from_path: &str,
    relation: &str,
    to_path: &str,
) -> Result<MutationOutcome<Value>> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let from_parsed = homestead_core::paths::parse_resource_path(from_path)?;
    let to_parsed = homestead_core::paths::parse_resource_path(to_path)?;
    let canonical_from = from_parsed.full_path();
    let canonical_to = to_parsed.full_path();
    let from_coll = from_parsed.collection.as_str();
    let to_coll = to_parsed.collection.as_str();

    let from_rec = visible_raw_by_path(hub, who, &canonical_from, RecordVerb::Read)?;
    let to_rec = visible_raw_by_path(hub, who, &canonical_to, RecordVerb::Read)?;
    let d_from = link_record_decision(hub, who, actor_override, from_coll, Some(&from_rec))?;
    let d_to = link_record_decision(hub, who, actor_override, to_coll, Some(&to_rec))?;
    let best = match (&d_from, &d_to) {
        (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
        (Decision::RequireProposal { .. }, _) => d_from,
        (_, Decision::RequireProposal { .. }) => d_to,
        _ => d_from,
    };

    match best {
        Decision::Allow => {
            hub.store
                .link(&canonical_from, relation, &canonical_to, &who.path())?;
            note(hub, who, from_coll, true);
            Ok(MutationOutcome::Immediate(serde_json::json!({
                "from_path": canonical_from,
                "relation": relation,
                "to_path": canonical_to,
            })))
        }
        Decision::RequireProposal { reason } => {
            let actor = match actor_override {
                Some(a) => a.clone(),
                None => hub.store.actor_context(who)?,
            };
            let (_, op) = hub.store.create_proposal(
                who,
                &actor,
                CreateProposalInput {
                    title: String::new(),
                    reason: String::new(),
                    policy_reason: reason,
                    derived_from: Vec::new(),
                    changes: vec![ProposalChange::LinkCreate {
                        from_path: canonical_from,
                        relation: relation.to_string(),
                        to_path: canonical_to,
                    }],
                    unwrap_single: true,
                },
            )?;
            Ok(MutationOutcome::Pending(op))
        }
        Decision::Deny { .. } => Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to create links",
            who.path()
        ))),
    }
}

/// Deletes a cross-record link immediately or stages a proposal (`202 Accepted`).
pub fn link_delete_or_propose(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    from_path: &str,
    relation: &str,
    to_path: &str,
) -> Result<MutationOutcome<Value>> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let from_parsed = homestead_core::paths::parse_resource_path(from_path)?;
    let to_parsed = homestead_core::paths::parse_resource_path(to_path)?;
    let canonical_from = from_parsed.full_path();
    let canonical_to = to_parsed.full_path();
    let from_coll = from_parsed.collection.as_str();
    let to_coll = to_parsed.collection.as_str();

    check_app_scope(who, from_coll, RecordVerb::Read)?;
    check_app_scope(who, to_coll, RecordVerb::Read)?;
    let mut from_rec_opt = None;
    let mut to_rec_opt = None;
    for (idx, (coll, full)) in [(from_coll, &canonical_from), (to_coll, &canonical_to)]
        .into_iter()
        .enumerate()
    {
        if let Ok(rec) = hub.store.get_by_path(full) {
            if !hub
                .store
                .authorize_record(who, coll, coll, &rec, RecordVerb::Read)?
            {
                return Err(Error::NotFound(format!("{full} not found")));
            }
            if idx == 0 {
                from_rec_opt = Some(rec);
            } else {
                to_rec_opt = Some(rec);
            }
        }
    }
    let d_from = link_record_decision(hub, who, actor_override, from_coll, from_rec_opt.as_ref())?;
    let d_to = link_record_decision(hub, who, actor_override, to_coll, to_rec_opt.as_ref())?;
    let best = match (&d_from, &d_to) {
        (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
        (Decision::RequireProposal { .. }, _) => d_from,
        (_, Decision::RequireProposal { .. }) => d_to,
        _ => d_from,
    };

    match best {
        Decision::Allow => {
            hub.store
                .unlink(&canonical_from, relation, &canonical_to)?;
            note(hub, who, from_coll, true);
            Ok(MutationOutcome::Immediate(serde_json::json!({
                "deleted": true,
                "from_path": canonical_from,
                "relation": relation,
                "to_path": canonical_to,
            })))
        }
        Decision::RequireProposal { reason } => {
            let actor = match actor_override {
                Some(a) => a.clone(),
                None => hub.store.actor_context(who)?,
            };
            let (_, op) = hub.store.create_proposal(
                who,
                &actor,
                CreateProposalInput {
                    title: String::new(),
                    reason: String::new(),
                    policy_reason: reason,
                    derived_from: Vec::new(),
                    changes: vec![ProposalChange::LinkDelete {
                        from_path: canonical_from,
                        relation: relation.to_string(),
                        to_path: canonical_to,
                    }],
                    unwrap_single: true,
                },
            )?;
            Ok(MutationOutcome::Pending(op))
        }
        Decision::Deny { .. } => Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to delete links",
            who.path()
        ))),
    }
}

fn can_mutate_link_record(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    record: Option<&Resource>,
) -> Result<bool> {
    match record {
        Some(rec) => Ok(hub.store.authorize_record(
            who,
            collection,
            collection,
            rec,
            RecordVerb::Update,
        )? || hub.store.authorize_record(
            who,
            collection,
            collection,
            rec,
            RecordVerb::Extend,
        )?),
        None => Ok(who.is_admin()
            || matches!(
                who,
                Principal::App {
                    scopes,
                    user: None,
                    ..
                } if app_allows_record_verb(scopes, collection, RecordVerb::Update)
                    || app_allows_record_verb(scopes, collection, RecordVerb::Extend)
            )),
    }
}

/// Creates a cross-record link, verifying read permission on both endpoints
/// plus write (or extend) permission on at least one endpoint.
pub fn link_create_with_version(
    hub: &Hub,
    who: &Principal,
    from_path: &str,
    relation: &str,
    to_path: &str,
    _schema_version: Option<u32>,
) -> Result<Value> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let from_parsed = homestead_core::paths::parse_resource_path(from_path)?;
    let to_parsed = homestead_core::paths::parse_resource_path(to_path)?;
    let canonical_from = from_parsed.full_path();
    let canonical_to = to_parsed.full_path();
    let from_coll = from_parsed.collection.as_str();
    let to_coll = to_parsed.collection.as_str();

    let from_rec = visible_raw_by_path(hub, who, &canonical_from, RecordVerb::Read)?;
    let to_rec = visible_raw_by_path(hub, who, &canonical_to, RecordVerb::Read)?;
    if !can_mutate_link_record(hub, who, from_coll, Some(&from_rec))?
        && !can_mutate_link_record(hub, who, to_coll, Some(&to_rec))?
    {
        return Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to create links",
            who.path()
        )));
    }

    hub.store
        .link(&canonical_from, relation, &canonical_to, &who.path())?;
    note(hub, who, from_coll, true);
    Ok(serde_json::json!({
        "from_path": canonical_from,
        "relation": relation,
        "to_path": canonical_to,
    }))
}

/// Deletes a cross-record link, enforcing endpoint permissions.
pub fn link_delete_with_version(
    hub: &Hub,
    who: &Principal,
    from_path: &str,
    relation: &str,
    to_path: &str,
    _schema_version: Option<u32>,
) -> Result<Value> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let from_parsed = homestead_core::paths::parse_resource_path(from_path)?;
    let to_parsed = homestead_core::paths::parse_resource_path(to_path)?;
    let canonical_from = from_parsed.full_path();
    let canonical_to = to_parsed.full_path();
    let from_coll = from_parsed.collection.as_str();
    let to_coll = to_parsed.collection.as_str();

    check_app_scope(who, from_coll, RecordVerb::Read)?;
    check_app_scope(who, to_coll, RecordVerb::Read)?;
    let mut from_rec_opt = None;
    let mut to_rec_opt = None;
    for (idx, (coll, full)) in [(from_coll, &canonical_from), (to_coll, &canonical_to)]
        .into_iter()
        .enumerate()
    {
        if let Ok(rec) = hub.store.get_by_path(full) {
            if !hub
                .store
                .authorize_record(who, coll, coll, &rec, RecordVerb::Read)?
            {
                return Err(Error::NotFound(format!("{full} not found")));
            }
            if idx == 0 {
                from_rec_opt = Some(rec);
            } else {
                to_rec_opt = Some(rec);
            }
        }
    }
    if !can_mutate_link_record(hub, who, from_coll, from_rec_opt.as_ref())?
        && !can_mutate_link_record(hub, who, to_coll, to_rec_opt.as_ref())?
    {
        return Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to delete links",
            who.path()
        )));
    }

    hub.store
        .unlink(&canonical_from, relation, &canonical_to)?;
    note(hub, who, from_coll, true);
    Ok(serde_json::json!({
        "deleted": true,
        "from_path": canonical_from,
        "relation": relation,
        "to_path": canonical_to,
    }))
}

fn endpoint_visible(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    raw_path: &str,
) -> bool {
    let Ok(parsed) = homestead_core::paths::parse_resource_path(raw_path) else {
        return false;
    };
    let canonical = parsed.full_path();
    let Ok(rec) = hub.store.get_by_path(&canonical) else {
        return false;
    };
    hub.store
        .authorize_record_with_actor(
            who,
            actor_override,
            &parsed.collection,
            &parsed.collection,
            &rec,
            RecordVerb::Read,
        )
        .unwrap_or(false)
}

/// Lists links touching `path`, optionally filtered by `relation` and
/// `direction` (`"from" | "to" | "both"`), hiding links to unreadable records.
pub fn link_list_with_version(
    hub: &Hub,
    who: &Principal,
    path: &str,
    relation: Option<&str>,
    direction: Option<&str>,
    _schema_version: Option<u32>,
) -> Result<Value> {
    link_list_with_actor(hub, who, None, path, relation, direction)
}

pub fn link_list_with_actor(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    path: &str,
    relation: Option<&str>,
    direction: Option<&str>,
) -> Result<Value> {
    let parsed = homestead_core::paths::parse_resource_path(path)?;
    let canonical = parsed.full_path();
    visible_raw_by_path_with_actor(hub, who, actor_override, &canonical, RecordVerb::Read, None)?;
    note(hub, who, &parsed.collection, false);

    let raw_links = hub.store.links_filtered(&canonical, relation, direction)?;

    let mut out = Vec::with_capacity(raw_links.len());
    for (raw_from, rel, raw_to) in raw_links {
        let from_ok = raw_from == canonical || endpoint_visible(hub, who, actor_override, &raw_from);
        let to_ok = raw_to == canonical || endpoint_visible(hub, who, actor_override, &raw_to);
        if from_ok && to_ok {
            out.push(serde_json::json!({
                "from_path": raw_from,
                "relation": rel,
                "to_path": raw_to,
            }));
        }
    }
    Ok(Value::Array(out))
}

/// Splits `receipts/rc1` into its collection and ID (top-level convenience).
pub fn split_path(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(c, id)| !c.is_empty() && !id.is_empty() && !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a record path like receipts/rc1")))
}

//! Record operations with permission checks and runtime binding translation,
//! shared by the HTTP API and the app runtime so both enforce the same rules.
//! Writes also fire triggers.

use homestead_core::access::{app_allows_record_verb, RecordVerb, VisibilityFilter};
use homestead_core::bindings::{self, Binding};
use homestead_core::{
    Access, Collection, Error, ListParams, ListResult, Principal, Resource, Result, Revision, Role,
};
use serde_json::{Map, Value};

use crate::Hub;

/// Picks the sanitized `ext.<namespace>` for an app principal.
pub(crate) fn app_namespace_for(app_id: &str, extensions: &[String]) -> String {
    let default_ns = bindings::sanitize_namespace(app_id);
    if extensions.iter().any(|e| e == &default_ns) {
        return default_ns;
    }
    if let Some(first) = extensions.first() {
        return bindings::sanitize_namespace(first);
    }
    default_ns
}

/// Looks up an app's declared `Collection` schema for a specific version.
pub(crate) fn app_collection_schema(
    hub: &Hub,
    app_id: &str,
    schema_version: u32,
    app_collection: &str,
) -> Result<Option<Collection>> {
    Ok(hub
        .store
        .app_schema(app_id, Some(schema_version))?
        .and_then(|rec| {
            rec.collections
                .into_iter()
                .find(|c| c.name == app_collection)
        }))
}

struct ResolvedTarget {
    /// Collection name checked against `Principal` scopes (app-local when bound).
    scope_collection: String,
    /// Underlying household collection in `Store`.
    target_collection: String,
    /// Active binding when `who` is an App and a binding row exists.
    binding: Option<Binding>,
    /// Sanitized namespace used for `ext.<ns>` spillover/lifting.
    app_namespace: String,
    /// Live target collection schema (loaded when bound).
    target_schema: Option<Collection>,
    /// App's declared collection schema for `app_collection` (if saved).
    app_schema: Option<Collection>,
}

fn resolve_target(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    schema_version: Option<u32>,
) -> Result<ResolvedTarget> {
    if let Principal::App { id, extensions, .. } = who {
        if let Some(binding) = hub.store.resolve_binding(id, collection, schema_version)? {
            let app_namespace = app_namespace_for(id, extensions);
            let target_schema = Some(hub.store.collection(&binding.target_collection)?);
            let app_schema =
                app_collection_schema(hub, id, binding.schema_version, &binding.app_collection)?;
            return Ok(ResolvedTarget {
                scope_collection: binding.app_collection.clone(),
                target_collection: binding.target_collection.clone(),
                binding: Some(binding),
                app_namespace,
                target_schema,
                app_schema,
            });
        }
        if let Some(ver) = schema_version {
            if hub.store.resolve_binding(id, collection, None)?.is_some() {
                return Err(Error::invalid(format!(
                    "apps/{id} has no binding for \"{collection}\" at schema version {ver}"
                )));
            }
        }
    }
    Ok(ResolvedTarget {
        scope_collection: collection.to_string(),
        target_collection: collection.to_string(),
        binding: None,
        app_namespace: String::new(),
        target_schema: None,
        app_schema: None,
    })
}

fn check_app_scope(who: &Principal, scope_collection: &str, verb: RecordVerb) -> Result<()> {
    match who {
        Principal::App { scopes, .. } => {
            if !app_allows_record_verb(scopes, scope_collection, verb) {
                let word = match verb {
                    RecordVerb::Read => "read",
                    RecordVerb::Extend => "extend",
                    RecordVerb::Share => "share",
                    _ => "write",
                };
                return Err(Error::PermissionDenied(format!(
                    "{} can't {word} {scope_collection}",
                    who.path()
                )));
            }
            Ok(())
        }
        Principal::Share { .. } => Err(Error::PermissionDenied(
            "shared pages can't access records directly".into(),
        )),
        Principal::Person { .. } => Ok(()),
    }
}

fn check_people_write_guard(who: &Principal, target_collection: &str, verb: RecordVerb) -> Result<()> {
    if target_collection == "people"
        && verb != RecordVerb::Read
        && who.acting_role().is_some_and(|r| r != Role::Admin)
    {
        return Err(Error::PermissionDenied(format!(
            "{} can't change people",
            who.path()
        )));
    }
    Ok(())
}

/// Minimal privacy projection on `people` records for `guest` callers:
/// keeps only `display_name` in `data` and strips `email`, `phone`, `role`, `ext`, `created_by`.
pub(crate) fn project_guest_person(who: &Principal, mut res: Resource) -> Resource {
    if res.collection == "people" && who.acting_role() == Some(Role::Guest) {
        let mut minimal = Map::new();
        if let Some(name) = res.data.remove("display_name") {
            minimal.insert("display_name".into(), name);
        }
        res.data = minimal;
        res.created_by = None;
    }
    res
}

/// Strips sensitive fields on a `people` JSON snapshot for `guest` callers.
pub(crate) fn project_guest_person_snapshot(who: &Principal, mut snap: Value) -> Value {
    if who.acting_role() != Some(Role::Guest) {
        return snap;
    }
    if let Some(obj) = snap.as_object_mut() {
        obj.retain(|k, _| {
            matches!(
                k.as_str(),
                "path" | "id" | "owner" | "display_name" | "create_time" | "update_time" | "delete_time" | "etag"
            )
        });
    }
    snap
}

fn access_to_verb(access: Access) -> RecordVerb {
    match access {
        Access::Read => RecordVerb::Read,
        Access::Extend => RecordVerb::Extend,
        Access::Write => RecordVerb::Update,
    }
}

fn visible_raw(
    hub: &Hub,
    who: &Principal,
    resolved: &ResolvedTarget,
    collection: &str,
    id: &str,
    verb: RecordVerb,
    schema_version: Option<u32>,
) -> Result<Resource> {
    check_app_scope(who, &resolved.scope_collection, verb)?;
    check_people_write_guard(who, &resolved.target_collection, verb)?;
    let res = hub.store.get_with_js(
        &resolved.target_collection,
        id,
        Some(&crate::runtime::eval_pure_compute),
    )?;
    if !who.can_see_owner(&res.owner) {
        return Err(Error::NotFound(format!("{collection}/{id} not found")));
    }
    if let Some(ref binding) = resolved.binding {
        if !bindings::record_matches_binding(binding, &res)? {
            return Err(Error::NotFound(format!("{collection}/{id} not found")));
        }
    }
    let can_read = hub.store.authorize_record(
        who,
        &resolved.target_collection,
        &resolved.scope_collection,
        &res,
        RecordVerb::Read,
        schema_version,
    )?;
    if !can_read {
        return Err(Error::NotFound(format!("{collection}/{id} not found")));
    }
    if verb != RecordVerb::Read {
        let can_verb = hub.store.authorize_record(
            who,
            &resolved.target_collection,
            &resolved.scope_collection,
            &res,
            verb,
            schema_version,
        )?;
        if !can_verb {
            return Err(Error::PermissionDenied(format!(
                "{} doesn't have permission for that action on {collection}/{id}",
                who.path()
            )));
        }
    }
    Ok(res)
}

fn maybe_project(resolved: &ResolvedTarget, who: &Principal, res: Resource) -> Resource {
    let projected = match &resolved.binding {
        Some(binding) => bindings::project_record(
            binding,
            &resolved.app_namespace,
            res,
            resolved.app_schema.as_ref(),
        ),
        None => res,
    };
    project_guest_person(who, projected)
}

/// Reads a record the caller may use. Records owned by someone the caller
/// can't see (or outside an active binding's filter or grants) answer "not found",
/// so their existence doesn't leak.
pub fn visible(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource> {
    visible_with_version(hub, who, collection, id, access, None)
}

pub fn visible_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
    schema_version: Option<u32>,
) -> Result<Resource> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    let raw = visible_raw(
        hub,
        who,
        &resolved,
        collection,
        id,
        access_to_verb(access),
        schema_version,
    )?;
    if access == Access::Read {
        note(hub, who, &resolved.target_collection, false);
    }
    Ok(maybe_project(&resolved, who, raw))
}

/// Counts what apps and guests read and change, for the access log.
/// People using the Homestead themselves aren't tracked.
pub fn note(hub: &Hub, who: &Principal, collection: &str, write: bool) {
    let name = match who {
        Principal::App {
            id,
            person: Some((p, _)),
            ..
        } => format!("apps/{id} for people/{p}"),
        Principal::App { id, .. } => format!("apps/{id}"),
        Principal::Share { share, person } => format!("people/{person} via shares/{share}"),
        Principal::Person { .. } => return,
    };
    let _ = hub.store.log_access(&name, collection, write);
}

pub fn list(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    params: ListParams,
) -> Result<ListResult> {
    list_with_version(hub, who, collection, params, None)
}

pub fn list_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    mut params: ListParams,
    schema_version: Option<u32>,
) -> Result<ListResult> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    check_app_scope(who, &resolved.scope_collection, RecordVerb::Read)?;
    let vis = hub.store.list_visibility_filter(
        who,
        &resolved.target_collection,
        &resolved.scope_collection,
        schema_version,
    )?;
    if vis == VisibilityFilter::None {
        if matches!(who, Principal::Person { role: Role::Guest, .. }) {
            return Err(Error::PermissionDenied(
                "guests only see resources shared with them".into(),
            ));
        }
        if matches!(who, Principal::App { person: Some((_, Role::Guest)), .. })
            && !hub.store.has_any_app_grant(who)?
        {
            return Err(Error::PermissionDenied(
                "you do not have access to this app's records".into(),
            ));
        }
        if resolved.target_collection != "people" {
            hub.store.collection(&resolved.target_collection)?;
        }
        note(hub, who, &resolved.target_collection, false);
        return Ok(ListResult {
            results: Vec::new(),
            next_page_token: None,
        });
    }
    note(hub, who, &resolved.target_collection, false);
    params.owners = who.visible_owners();
    params.visibility = vis;
    if let Some(ref binding) = resolved.binding {
        params.filter = bindings::translate_filter(
            binding,
            &resolved.app_namespace,
            params.filter.as_deref(),
            resolved.target_schema.as_ref(),
        )?;
        params.order_by = bindings::translate_order_by(
            binding,
            &resolved.app_namespace,
            params.order_by.as_deref(),
            resolved.target_schema.as_ref(),
        );
    }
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

    let mut res = hub.store.list_with_js(
        &resolved.target_collection,
        &params,
        Some(&crate::runtime::eval_pure_compute),
    )?;
    // Hybrid semantic + FTS5 Reciprocal Rank Fusion when `embed` tier is active (Task 29)
    if let Some(ref query) = search_q {
        if matches!(search_mode.as_str(), "auto" | "hybrid" | "semantic") {
            if let Ok((model_id, qvec)) = crate::ai::AiService::embed_text(hub, who, query) {
                if let Ok(sem_hits) = hub.store.semantic_search(
                    &resolved.target_collection,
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
                        let mut merged = Vec::with_capacity(fused.len());
                        for path in fused {
                            if let Some(existing) = by_path.remove(&path) {
                                merged.push(existing);
                            } else if let Some((c, id)) = path.split_once('/') {
                                if let Ok(rec) = hub.store.get_with_js(
                                    c,
                                    id,
                                    Some(&crate::runtime::eval_pure_compute),
                                ) {
                                    let allowed = rec.delete_time.is_none()
                                        && hub
                                            .store
                                            .authorize_record(
                                                who,
                                                c,
                                                &resolved.scope_collection,
                                                &rec,
                                                RecordVerb::Read,
                                                schema_version,
                                            )
                                            .unwrap_or(false);
                                    if allowed {
                                        merged.push(rec);
                                    }
                                }
                            }
                        }
                        res.results = merged;
                    }
                }
            }
        }
    }

    let needs_guest_proj =
        resolved.target_collection == "people" && who.acting_role() == Some(Role::Guest);
    if resolved.binding.is_some() || needs_guest_proj {
        res.results = res
            .results
            .into_iter()
            .map(|r| maybe_project(&resolved, who, r))
            .collect();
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

const OUTPUT_ONLY_KEYS: &[&str] = &[
    "path",
    "id",
    "created_by",
    "create_time",
    "update_time",
    "delete_time",
    "etag",
];

fn has_binding_filter(binding: &Binding) -> bool {
    binding
        .filter
        .as_deref()
        .is_some_and(|f| !f.trim().is_empty())
}

fn candidate_for_create(
    target_collection: &str,
    id: Option<&str>,
    owner: &str,
    translated: &Value,
    target_schema: Option<&Collection>,
) -> Result<Resource> {
    let mut data = match translated.as_object() {
        Some(obj) => obj.clone(),
        None => return Err(Error::invalid("a resource must be a JSON object")),
    };
    for key in OUTPUT_ONLY_KEYS {
        data.remove(*key);
    }
    data.remove("owner");
    if let Some(schema) = target_schema {
        let mut normalized = data.clone();
        if schema.validate(&mut normalized).is_ok() {
            data = normalized;
        }
    }
    let now = homestead_core::timefmt::now();
    Ok(Resource {
        collection: target_collection.to_string(),
        id: id.unwrap_or("").to_string(),
        owner: owner.to_string(),
        created_by: None,
        data,
        revision: 1,
        create_time: now.clone(),
        update_time: now,
        delete_time: None,
    })
}

fn candidate_for_update(
    current: &Resource,
    translated: &Value,
    target_schema: Option<&Collection>,
) -> Result<Resource> {
    let mut patch = translated.clone();
    if let Some(obj) = patch.as_object_mut() {
        for key in OUTPUT_ONLY_KEYS {
            obj.remove(*key);
        }
    } else {
        return Err(Error::invalid("an update must be a JSON object"));
    }
    let mut merged = Value::Object(current.data.clone());
    merged
        .as_object_mut()
        .expect("object")
        .insert("owner".into(), current.owner.clone().into());
    homestead_core::merge::apply(&mut merged, &patch);
    let mut data = match merged {
        Value::Object(m) => m,
        _ => return Err(Error::invalid("an update must be a JSON object")),
    };
    for key in OUTPUT_ONLY_KEYS {
        data.remove(*key);
    }
    let owner = match data.remove("owner") {
        None | Some(Value::Null) => current.owner.clone(),
        Some(Value::String(s)) => s,
        Some(_) => return Err(Error::invalid("owner must be a string")),
    };
    if let Some(schema) = target_schema {
        let mut normalized = data.clone();
        if schema.validate(&mut normalized).is_ok() {
            data = normalized;
        }
    }
    Ok(Resource {
        owner,
        data,
        revision: current.revision + 1,
        update_time: homestead_core::timefmt::now(),
        ..current.clone()
    })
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
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    let translated = match &resolved.binding {
        Some(binding) => bindings::translate_write_body(
            binding,
            &resolved.app_namespace,
            body,
            true,
            resolved.target_schema.as_ref(),
        )?,
        None => body,
    };
    let owner = translated
        .get("owner")
        .and_then(Value::as_str)
        .unwrap_or("household")
        .to_string();
    check_app_scope(who, &resolved.scope_collection, RecordVerb::Create)?;
    check_people_write_guard(who, &resolved.target_collection, RecordVerb::Create)?;
    if !who.can_see_owner(&owner) {
        return Err(Error::PermissionDenied(format!(
            "{} can't write records owned by \"{owner}\"",
            who.path()
        )));
    }
    who.check_ext(&translated)?;
    let candidate = candidate_for_create(
        &resolved.target_collection,
        id,
        &owner,
        &translated,
        resolved.target_schema.as_ref(),
    )?;
    if !hub.store.authorize_create(
        who,
        &resolved.target_collection,
        &resolved.scope_collection,
        &candidate.data,
        &owner,
        schema_version,
    )? {
        return Err(Error::PermissionDenied(format!(
            "{} doesn't have permission to create in \"{collection}\"",
            who.path()
        )));
    }
    if let Some(ref binding) = resolved.binding {
        if has_binding_filter(binding) && !bindings::record_matches_binding(binding, &candidate)? {
            return Err(Error::PermissionDenied(format!(
                "{} cannot create a record outside its binding filter for \"{}\"",
                who.path(),
                binding.app_collection
            )));
        }
    }
    let res = hub.store.create_as(
        &resolved.target_collection,
        id,
        translated,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, &resolved.target_collection, true);
    maybe_index_embedding(hub, who, &res);
    hub.runtime
        .record_changed_at_depth(hub, "create", &res, who, trigger_depth);
    Ok(maybe_project(&resolved, who, res))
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
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    let translated = match &resolved.binding {
        Some(binding) => bindings::translate_write_body(
            binding,
            &resolved.app_namespace,
            patch,
            false,
            resolved.target_schema.as_ref(),
        )?,
        None => patch,
    };
    // A patch that only touches `ext` needs just the `extend` level.
    let only_ext = translated
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "ext"));
    let verb = if only_ext {
        RecordVerb::Extend
    } else {
        RecordVerb::Update
    };
    let current = visible_raw(hub, who, &resolved, collection, id, verb, schema_version)?;
    who.check_ext(&translated)?;
    if let Some(owner) = translated.get("owner").and_then(Value::as_str) {
        if !who.can_see_owner(owner) {
            return Err(Error::PermissionDenied(format!(
                "{} can't assign owner \"{owner}\"",
                who.path()
            )));
        }
    }
    let candidate =
        candidate_for_update(&current, &translated, resolved.target_schema.as_ref())?;
    if !only_ext
        && !hub.store.authorize_reparent(
            who,
            &resolved.target_collection,
            &resolved.scope_collection,
            &current,
            &candidate.data,
            schema_version,
        )?
    {
        return Err(Error::PermissionDenied(format!(
            "{} cannot move {collection}/{id} into a destination without create permission",
            who.path()
        )));
    }
    if let Some(ref binding) = resolved.binding {
        if has_binding_filter(binding) && !bindings::record_matches_binding(binding, &candidate)? {
            return Err(Error::PermissionDenied(format!(
                "{} cannot update {collection}/{id} outside its binding filter for \"{}\"",
                who.path(),
                binding.app_collection
            )));
        }
    }
    let res = hub.store.update_with_js_as(
        &resolved.target_collection,
        id,
        translated,
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
        Some(&crate::runtime::eval_pure_compute),
    )?;
    note(hub, who, &resolved.target_collection, true);
    maybe_index_embedding(hub, who, &res);
    hub.runtime
        .record_changed_at_depth(hub, "update", &res, who, trigger_depth);
    Ok(maybe_project(&resolved, who, res))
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

pub fn delete_with_version_and_depth(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(
        hub,
        who,
        &resolved,
        collection,
        id,
        RecordVerb::Delete,
        schema_version,
    )?;
    let res = hub.store.delete_as(
        &resolved.target_collection,
        id,
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime
        .record_changed_at_depth(hub, "delete", &res, who, trigger_depth);
    Ok(maybe_project(&resolved, who, res))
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
    schema_version: Option<u32>,
    trigger_depth: u8,
) -> Result<Resource> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(
        hub,
        who,
        &resolved,
        collection,
        id,
        RecordVerb::Delete,
        schema_version,
    )?;
    let res = hub.store.undelete_as(
        &resolved.target_collection,
        id,
        if_match,
        &who.path(),
        who.acting_person().as_deref(),
    )?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime
        .record_changed_at_depth(hub, "create", &res, who, trigger_depth);
    Ok(maybe_project(&resolved, who, res))
}

pub fn revisions_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    schema_version: Option<u32>,
) -> Result<Vec<Revision>> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(
        hub,
        who,
        &resolved,
        collection,
        id,
        RecordVerb::Read,
        schema_version,
    )?;
    note(hub, who, &resolved.target_collection, false);
    let mut revisions = hub.store.revisions(&resolved.target_collection, id)?;
    let guest_people =
        resolved.target_collection == "people" && who.acting_role() == Some(Role::Guest);
    let Some(ref binding) = resolved.binding else {
        if guest_people {
            for rev in &mut revisions {
                rev.snapshot = project_guest_person_snapshot(who, rev.snapshot.clone());
            }
        }
        return Ok(revisions);
    };
    let mut out = Vec::with_capacity(revisions.len());
    for mut rev in revisions {
        if !bindings::snapshot_matches_binding(binding, &rev.snapshot)? {
            continue;
        }
        rev.path = format!("{}/{}/revisions/{}", binding.app_collection, id, rev.revision_id);
        rev.snapshot = bindings::project_snapshot(
            binding,
            &resolved.app_namespace,
            rev.snapshot,
            resolved.app_schema.as_ref(),
        );
        if guest_people {
            rev.snapshot = project_guest_person_snapshot(who, rev.snapshot);
        }
        out.push(rev);
    }
    Ok(out)
}

fn can_mutate_link_record(
    hub: &Hub,
    who: &Principal,
    resolved: &ResolvedTarget,
    record: Option<&Resource>,
    schema_version: Option<u32>,
) -> Result<bool> {
    if check_people_write_guard(who, &resolved.target_collection, RecordVerb::Update).is_err() {
        return Ok(false);
    }
    match record {
        Some(rec) => Ok(hub.store.authorize_record(
            who,
            &resolved.target_collection,
            &resolved.scope_collection,
            rec,
            RecordVerb::Update,
            schema_version,
        )? || hub.store.authorize_record(
            who,
            &resolved.target_collection,
            &resolved.scope_collection,
            rec,
            RecordVerb::Extend,
            schema_version,
        )?),
        None => Ok(who.is_admin()
            || matches!(
                who,
                Principal::App { scopes, person: None, .. }
                    if app_allows_record_verb(scopes, &resolved.scope_collection, RecordVerb::Update)
                        || app_allows_record_verb(scopes, &resolved.scope_collection, RecordVerb::Extend)
            )),
    }
}

/// Creates a cross-record link, resolving app-local collection paths through
/// active bindings and verifying read permission on both endpoints plus write
/// (or extend) permission on at least one endpoint.
pub fn link_create_with_version(
    hub: &Hub,
    who: &Principal,
    from_path: &str,
    relation: &str,
    to_path: &str,
    schema_version: Option<u32>,
) -> Result<Value> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let (from_coll, from_id) = split_path(from_path)?;
    let (to_coll, to_id) = split_path(to_path)?;
    let from_res = resolve_target(hub, who, from_coll, schema_version)?;
    let to_res = resolve_target(hub, who, to_coll, schema_version)?;

    let from_rec = visible_raw(
        hub,
        who,
        &from_res,
        from_coll,
        from_id,
        RecordVerb::Read,
        schema_version,
    )?;
    let to_rec = visible_raw(
        hub,
        who,
        &to_res,
        to_coll,
        to_id,
        RecordVerb::Read,
        schema_version,
    )?;
    if !can_mutate_link_record(hub, who, &from_res, Some(&from_rec), schema_version)?
        && !can_mutate_link_record(hub, who, &to_res, Some(&to_rec), schema_version)?
    {
        return Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to create links",
            who.path()
        )));
    }

    let canonical_from = format!("{}/{from_id}", from_res.target_collection);
    let canonical_to = format!("{}/{to_id}", to_res.target_collection);
    hub.store
        .link(&canonical_from, relation, &canonical_to, &who.path())?;
    note(hub, who, &from_res.target_collection, true);
    Ok(serde_json::json!({
        "from_path": format!("{from_coll}/{from_id}"),
        "relation": relation,
        "to_path": format!("{to_coll}/{to_id}"),
    }))
}

/// Deletes a cross-record link, resolving app-local collection paths through
/// active bindings and enforcing endpoint permissions.
pub fn link_delete_with_version(
    hub: &Hub,
    who: &Principal,
    from_path: &str,
    relation: &str,
    to_path: &str,
    schema_version: Option<u32>,
) -> Result<Value> {
    if relation.trim().is_empty() {
        return Err(Error::invalid("relation must not be empty"));
    }
    let (from_coll, from_id) = split_path(from_path)?;
    let (to_coll, to_id) = split_path(to_path)?;
    let from_res = resolve_target(hub, who, from_coll, schema_version)?;
    let to_res = resolve_target(hub, who, to_coll, schema_version)?;

    check_app_scope(who, &from_res.scope_collection, RecordVerb::Read)?;
    check_app_scope(who, &to_res.scope_collection, RecordVerb::Read)?;
    let mut from_rec_opt = None;
    let mut to_rec_opt = None;
    // If either endpoint still exists, ensure it's visible to the caller.
    for (idx, (res, coll, id)) in [
        (&from_res, from_coll, from_id),
        (&to_res, to_coll, to_id),
    ]
    .into_iter()
    .enumerate()
    {
        if let Ok(rec) = hub.store.get(&res.target_collection, id) {
            if !who.can_see_owner(&rec.owner) {
                return Err(Error::NotFound(format!("{coll}/{id} not found")));
            }
            if let Some(ref binding) = res.binding {
                if !bindings::record_matches_binding(binding, &rec)? {
                    return Err(Error::NotFound(format!("{coll}/{id} not found")));
                }
            }
            if !hub.store.authorize_record(
                who,
                &res.target_collection,
                &res.scope_collection,
                &rec,
                RecordVerb::Read,
                schema_version,
            )? {
                return Err(Error::NotFound(format!("{coll}/{id} not found")));
            }
            if idx == 0 {
                from_rec_opt = Some(rec);
            } else {
                to_rec_opt = Some(rec);
            }
        }
    }
    if !can_mutate_link_record(hub, who, &from_res, from_rec_opt.as_ref(), schema_version)?
        && !can_mutate_link_record(hub, who, &to_res, to_rec_opt.as_ref(), schema_version)?
    {
        return Err(Error::PermissionDenied(format!(
            "{} needs write or extend permission on \"{from_coll}\" or \"{to_coll}\" to delete links",
            who.path()
        )));
    }

    let canonical_from = format!("{}/{from_id}", from_res.target_collection);
    let canonical_to = format!("{}/{to_id}", to_res.target_collection);
    hub.store
        .unlink(&canonical_from, relation, &canonical_to)?;
    note(hub, who, &from_res.target_collection, true);
    Ok(serde_json::json!({
        "deleted": true,
        "from_path": format!("{from_coll}/{from_id}"),
        "relation": relation,
        "to_path": format!("{to_coll}/{to_id}"),
    }))
}

fn project_link_endpoint(
    hub: &Hub,
    who: &Principal,
    raw_path: &str,
    active_bindings: &[Binding],
    all_bound_app_colls: &std::collections::HashSet<String>,
) -> Option<String> {
    let (target_coll, rec_id) = split_path(raw_path).ok()?;
    let rec = hub.store.get(target_coll, rec_id).ok()?;
    if !who.can_see_owner(&rec.owner) {
        return None;
    }
    match who {
        Principal::App { .. } => {
            let matching_bindings: Vec<&Binding> = active_bindings
                .iter()
                .filter(|b| b.target_collection == target_coll)
                .collect();
            if !matching_bindings.is_empty() {
                for b in matching_bindings {
                    if !hub
                        .store
                        .authorize_record(
                            who,
                            target_coll,
                            &b.app_collection,
                            &rec,
                            RecordVerb::Read,
                            None,
                        )
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    if bindings::record_matches_binding(b, &rec).unwrap_or(false) {
                        return Some(format!("{}/{rec_id}", b.app_collection));
                    }
                }
                return None;
            }
            if all_bound_app_colls.contains(target_coll) {
                return None;
            }
            if !hub
                .store
                .authorize_record(who, target_coll, target_coll, &rec, RecordVerb::Read, None)
                .unwrap_or(false)
            {
                return None;
            }
            Some(raw_path.to_string())
        }
        _ => {
            if !hub
                .store
                .authorize_record(who, target_coll, target_coll, &rec, RecordVerb::Read, None)
                .unwrap_or(false)
            {
                return None;
            }
            Some(raw_path.to_string())
        }
    }
}

/// Lists links touching `path`, optionally filtered by `relation` and
/// `direction` (`"from" | "to" | "both"`), projecting endpoints back to
/// app-local collection names and hiding links to unreadable collections/records.
pub fn link_list_with_version(
    hub: &Hub,
    who: &Principal,
    path: &str,
    relation: Option<&str>,
    direction: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Value> {
    let (coll, id) = split_path(path)?;
    let resolved = resolve_target(hub, who, coll, schema_version)?;
    visible_raw(
        hub,
        who,
        &resolved,
        coll,
        id,
        RecordVerb::Read,
        schema_version,
    )?;
    note(hub, who, &resolved.target_collection, false);

    let canonical = format!("{}/{id}", resolved.target_collection);
    let queried_projected = format!("{coll}/{id}");
    let raw_links = hub.store.links_filtered(&canonical, relation, direction)?;

    let (active_bindings, all_bound_app_colls) = if let Principal::App { id: app_id, .. } = who {
        let active = hub.store.active_bindings_for_app(app_id, schema_version)?;
        let all_bound: std::collections::HashSet<String> = hub
            .store
            .bindings(Some(app_id), None)?
            .into_iter()
            .map(|b| b.app_collection)
            .collect();
        (active, all_bound)
    } else {
        (Vec::new(), std::collections::HashSet::new())
    };

    let mut out = Vec::with_capacity(raw_links.len());
    for (raw_from, rel, raw_to) in raw_links {
        let proj_from = if raw_from == canonical {
            Some(queried_projected.clone())
        } else {
            project_link_endpoint(hub, who, &raw_from, &active_bindings, &all_bound_app_colls)
        };
        let proj_to = if raw_to == canonical {
            Some(queried_projected.clone())
        } else {
            project_link_endpoint(hub, who, &raw_to, &active_bindings, &all_bound_app_colls)
        };
        if let (Some(from_path), Some(to_path)) = (proj_from, proj_to) {
            out.push(serde_json::json!({
                "from_path": from_path,
                "relation": rel,
                "to_path": to_path,
            }));
        }
    }
    Ok(Value::Array(out))
}

/// Splits `receipts/rc1` into its collection and ID.
pub fn split_path(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(c, id)| !c.is_empty() && !id.is_empty() && !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a record path like receipts/rc1")))
}

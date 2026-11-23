//! Record operations with permission checks and runtime binding translation,
//! shared by the HTTP API and the app runtime so both enforce the same rules.
//! Writes also fire triggers.

use homestead_core::bindings::{self, Binding};
use homestead_core::{
    Access, Collection, Error, ListParams, ListResult, Principal, Resource, Result, Revision, Role,
};
use serde_json::Value;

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

fn check_people_write_guard(who: &Principal, target_collection: &str, access: Access) -> Result<()> {
    if target_collection == "people" && access != Access::Read {
        if let Principal::App {
            person: Some((_, role)),
            ..
        } = who
        {
            if *role != Role::Admin {
                return Err(Error::PermissionDenied(format!(
                    "{} can't change people",
                    who.path()
                )));
            }
        }
    }
    Ok(())
}

fn visible_raw(
    hub: &Hub,
    who: &Principal,
    resolved: &ResolvedTarget,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource> {
    who.check(access, &resolved.scope_collection, None)?;
    check_people_write_guard(who, &resolved.target_collection, access)?;
    let res = hub.store.get(&resolved.target_collection, id)?;
    if !who.can_see_owner(&res.owner) {
        return Err(Error::NotFound(format!("{collection}/{id} not found")));
    }
    if let Some(ref binding) = resolved.binding {
        if !bindings::record_matches_binding(binding, &res)? {
            return Err(Error::NotFound(format!("{collection}/{id} not found")));
        }
    }
    Ok(res)
}

fn maybe_project(resolved: &ResolvedTarget, res: Resource) -> Resource {
    match &resolved.binding {
        Some(binding) => bindings::project_record(
            binding,
            &resolved.app_namespace,
            res,
            resolved.app_schema.as_ref(),
        ),
        None => res,
    }
}

/// Reads a record the caller may use. Records owned by someone the caller
/// can't see (or outside an active binding's filter) answer "not found", so
/// their existence doesn't leak.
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
    let raw = visible_raw(hub, who, &resolved, collection, id, access)?;
    if access == Access::Read {
        note(hub, who, &resolved.target_collection, false);
    }
    Ok(maybe_project(&resolved, raw))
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
    who.check(Access::Read, &resolved.scope_collection, None)?;
    note(hub, who, &resolved.target_collection, false);
    params.owners = who.visible_owners();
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
    let mut res = hub.store.list(&resolved.target_collection, &params)?;
    if resolved.binding.is_some() {
        res.results = res
            .results
            .into_iter()
            .map(|r| maybe_project(&resolved, r))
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
    create_with_version(hub, who, collection, id, body, None)
}

pub fn create_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: Option<&str>,
    body: Value,
    schema_version: Option<u32>,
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
    who.check(Access::Write, &resolved.scope_collection, Some(&owner))?;
    check_people_write_guard(who, &resolved.target_collection, Access::Write)?;
    who.check_ext(&translated)?;
    let res = hub
        .store
        .create(&resolved.target_collection, id, translated, &who.path())?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime.record_changed(hub, "create", &res, who);
    Ok(maybe_project(&resolved, res))
}

pub fn update(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<Resource> {
    update_with_version(hub, who, collection, id, patch, if_match, None)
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
    let access = if only_ext {
        Access::Extend
    } else {
        Access::Write
    };
    visible_raw(hub, who, &resolved, collection, id, access)?;
    who.check_ext(&translated)?;
    if let Some(owner) = translated.get("owner").and_then(Value::as_str) {
        who.check(Access::Write, &resolved.scope_collection, Some(owner))?;
    }
    let res =
        hub.store
            .update(&resolved.target_collection, id, translated, if_match, &who.path())?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime.record_changed(hub, "update", &res, who);
    Ok(maybe_project(&resolved, res))
}

pub fn delete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    delete_with_version(hub, who, collection, id, if_match, None)
}

pub fn delete_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Resource> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(hub, who, &resolved, collection, id, Access::Write)?;
    let res = hub
        .store
        .delete(&resolved.target_collection, id, if_match, &who.path())?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime.record_changed(hub, "delete", &res, who);
    Ok(maybe_project(&resolved, res))
}

pub fn undelete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    undelete_with_version(hub, who, collection, id, if_match, None)
}

pub fn undelete_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
    schema_version: Option<u32>,
) -> Result<Resource> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(hub, who, &resolved, collection, id, Access::Write)?;
    let res = hub
        .store
        .undelete(&resolved.target_collection, id, if_match, &who.path())?;
    note(hub, who, &resolved.target_collection, true);
    hub.runtime.record_changed(hub, "create", &res, who);
    Ok(maybe_project(&resolved, res))
}

pub fn revisions_with_version(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    schema_version: Option<u32>,
) -> Result<Vec<Revision>> {
    let resolved = resolve_target(hub, who, collection, schema_version)?;
    visible_raw(hub, who, &resolved, collection, id, Access::Read)?;
    note(hub, who, &resolved.target_collection, false);
    let revisions = hub.store.revisions(&resolved.target_collection, id)?;
    let Some(ref binding) = resolved.binding else {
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
        out.push(rev);
    }
    Ok(out)
}

/// Splits `receipts/rc1` into its collection and ID.
pub fn split_path(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(c, id)| !c.is_empty() && !id.is_empty() && !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a record path like receipts/rc1")))
}

//! Record operations with permission checks, shared by the HTTP API and the
//! app runtime so both enforce the same rules. Writes also fire triggers.

use homestead_core::{Access, Error, ListParams, ListResult, Principal, Resource, Result};
use serde_json::Value;

use crate::Hub;

/// Reads a record the caller may use. Records owned by someone the caller
/// can't see answer "not found", so their existence doesn't leak.
pub fn visible(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    access: Access,
) -> Result<Resource> {
    who.check(access, collection, None)?;
    let res = hub.store.get(collection, id)?;
    if !who.can_see_owner(&res.owner) {
        return Err(Error::NotFound(format!("{collection}/{id} not found")));
    }
    if access == Access::Read {
        note(hub, who, collection, false);
    }
    Ok(res)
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
    mut params: ListParams,
) -> Result<ListResult> {
    who.check(Access::Read, collection, None)?;
    note(hub, who, collection, false);
    params.owners = who.visible_owners();
    hub.store.list(collection, &params)
}

pub fn create(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: Option<&str>,
    mut body: Value,
) -> Result<Resource> {
    let owner = body
        .get("owner")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| who.default_owner());
    who.check(Access::Write, collection, Some(&owner))?;
    who.check_ext(&body)?;
    if let Some(obj) = body.as_object_mut() {
        obj.insert("owner".into(), Value::String(owner));
    }
    let res = hub.store.create(collection, id, body, &who.path())?;
    note(hub, who, collection, true);
    hub.runtime.record_changed(hub, "create", &res, who);
    Ok(res)
}

pub fn update(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    patch: Value,
    if_match: Option<&str>,
) -> Result<Resource> {
    // A patch that only touches `ext` needs just the `extend` level.
    let only_ext = patch
        .as_object()
        .is_some_and(|o| o.keys().all(|k| k == "ext"));
    let access = if only_ext {
        Access::Extend
    } else {
        Access::Write
    };
    visible(hub, who, collection, id, access)?;
    who.check_ext(&patch)?;
    if let Some(owner) = patch.get("owner").and_then(Value::as_str) {
        who.check(Access::Write, collection, Some(owner))?;
    }
    let res = hub
        .store
        .update(collection, id, patch, if_match, &who.path())?;
    note(hub, who, collection, true);
    hub.runtime.record_changed(hub, "update", &res, who);
    Ok(res)
}

pub fn delete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    visible(hub, who, collection, id, Access::Write)?;
    let res = hub.store.delete(collection, id, if_match, &who.path())?;
    note(hub, who, collection, true);
    hub.runtime.record_changed(hub, "delete", &res, who);
    Ok(res)
}

pub fn undelete(
    hub: &Hub,
    who: &Principal,
    collection: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<Resource> {
    visible(hub, who, collection, id, Access::Write)?;
    let res = hub.store.undelete(collection, id, if_match, &who.path())?;
    hub.runtime.record_changed(hub, "create", &res, who);
    Ok(res)
}

/// Splits `receipts/rc1` into its collection and ID.
pub fn split_path(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(c, id)| !c.is_empty() && !id.is_empty() && !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" is not a record path like receipts/rc1")))
}

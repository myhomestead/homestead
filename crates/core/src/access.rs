//! Household access control: simple role + owner + per-app scope enforcement.
//!
//! Model:
//! - **Admin**: full access to household records, their own private records, and `people`.
//! - **Member**: full read/write access to household records and their own private records;
//!   read-only access to `people`.
//! - **Guest**: no direct collection or blob access (guests only access published Guest Share
//!   surfaces, authorized by `Principal::Share`).
//! - **App (`Principal::App`)**: bounded by its declared collection/blob scopes; when acting
//!   on behalf of a signed-in person, bounded by the intersection of the app's scopes and
//!   the person's role/owner visibility.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::{Access, Principal, Role};
use crate::blob::Blob;
use crate::store::{Resource, Store};
use crate::Result;

/// Record-level verb checked against caller permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordVerb {
    Read,
    Create,
    Extend,
    Update,
    Delete,
}

impl RecordVerb {
    /// The minimum coarse app scope level required for this verb.
    pub fn required_app_access(self) -> Access {
        match self {
            Self::Read => Access::Read,
            Self::Extend => Access::Extend,
            Self::Create | Self::Update | Self::Delete => Access::Write,
        }
    }
}

/// Collection-level visibility filter for `Store::list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VisibilityFilter {
    /// Caller may list all owner-visible records in the collection.
    #[default]
    All,
    /// Caller has no access to records in this collection.
    None,
}

/// Whether an app's scopes allow `verb` on `app_collection`.
pub fn app_allows_record_verb(scopes: &[String], app_collection: &str, verb: RecordVerb) -> bool {
    let needed = verb.required_app_access();
    scopes.iter().any(|s| {
        let Some((coll, level)) = s.split_once(':') else {
            return false;
        };
        let coll_ok = coll == "*" || coll == app_collection;
        let level_ok = match level {
            "write" => true,
            "extend" => needed != Access::Write,
            "read" => needed == Access::Read,
            _ => false,
        };
        coll_ok && level_ok
    })
}

/// Whether an app's scopes allow `access` (`Read` or `Write`) on blobs.
pub fn app_allows_blob(scopes: &[String], access: Access) -> bool {
    scopes.iter().any(|s| {
        let Some((coll, level)) = s.split_once(':') else {
            return false;
        };
        match (coll, level) {
            ("*" | "blobs", "write") => true,
            ("*" | "blobs", "read") => access == Access::Read,
            _ => false,
        }
    })
}

fn role_allows_record(role: Role, target_collection: &str, verb: RecordVerb) -> bool {
    match role {
        Role::Admin => true,
        Role::Member => target_collection != "people" || verb == RecordVerb::Read,
        Role::Guest => false,
    }
}

fn principal_allows_record(
    who: &Principal,
    target_collection: &str,
    app_scope_collection: &str,
    verb: RecordVerb,
) -> bool {
    match who {
        Principal::Person { role, .. } => role_allows_record(*role, target_collection, verb),
        Principal::App { scopes, person, .. } => {
            if !app_allows_record_verb(scopes, app_scope_collection, verb) {
                return false;
            }
            match person {
                None => true,
                Some((_, role)) => role_allows_record(*role, target_collection, verb),
            }
        }
        Principal::Share { .. } => false,
    }
}

fn principal_allows_blob(who: &Principal, access: Access) -> bool {
    match who {
        Principal::Person { role, .. } => matches!(role, Role::Admin | Role::Member),
        Principal::App { scopes, person, .. } => {
            if !app_allows_blob(scopes, access) {
                return false;
            }
            match person {
                None => true,
                Some((_, role)) => matches!(role, Role::Admin | Role::Member),
            }
        }
        Principal::Share { .. } => false,
    }
}

impl Store {
    /// Checks whether `who` can perform `verb` on an existing `record` in `target_collection`.
    pub fn authorize_record(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
    ) -> Result<bool> {
        if !who.can_see_owner(&record.owner) {
            return Ok(false);
        }
        Ok(principal_allows_record(
            who,
            target_collection,
            app_scope_collection,
            verb,
        ))
    }

    /// Checks whether `who` can create a record in `target_collection` with `owner`.
    pub fn authorize_create(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        owner: &str,
    ) -> Result<bool> {
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        Ok(principal_allows_record(
            who,
            target_collection,
            app_scope_collection,
            RecordVerb::Create,
        ))
    }

    /// Computes the visibility filter for listing `target_collection`.
    pub fn list_visibility_filter(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
    ) -> Result<VisibilityFilter> {
        Ok(
            if principal_allows_record(who, target_collection, app_scope_collection, RecordVerb::Read)
            {
                VisibilityFilter::All
            } else {
                VisibilityFilter::None
            },
        )
    }

    /// Checks whether `who` can read a change-feed snapshot in `target_collection`.
    pub fn can_read_snapshot(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        snapshot: &Value,
    ) -> Result<bool> {
        let owner = snapshot
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or("household");
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        Ok(principal_allows_record(
            who,
            target_collection,
            app_scope_collection,
            RecordVerb::Read,
        ))
    }

    /// True if `who` is allowed to read or delete `blob`.
    pub fn authorize_blob(&self, who: &Principal, blob: &Blob, access: Access) -> Result<bool> {
        if !who.can_see_owner(&blob.owner) {
            return Ok(false);
        }
        Ok(principal_allows_blob(who, access))
    }

    /// True if `who` is allowed to upload a new blob with `owner`.
    pub fn authorize_blob_upload(&self, who: &Principal, owner: &str) -> Result<bool> {
        if !who.can_see_owner(owner) {
            return Ok(false);
        }
        Ok(principal_allows_blob(who, Access::Write))
    }

    /// Lists blobs visible to `who`.
    pub fn visible_blobs(&self, who: &Principal, limit: i64) -> Result<Vec<Blob>> {
        if !principal_allows_blob(who, Access::Read) {
            return Ok(Vec::new());
        }
        let owners = who.visible_owners();
        self.blobs(owners.as_deref(), limit.clamp(1, 1000))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_and_app_scope_matrix() {
        let store = Store::open_in_memory().unwrap();
        let admin = Principal::Person {
            id: "alex".into(),
            role: Role::Admin,
        };
        let member = Principal::Person {
            id: "sam".into(),
            role: Role::Member,
        };
        let guest = Principal::Person {
            id: "cpa".into(),
            role: Role::Guest,
        };
        let app_for_member = Principal::App {
            id: "grocery-list".into(),
            scopes: vec!["grocery_items:write".into(), "blobs:read".into()],
            extensions: vec![],
            person: Some(("sam".into(), Role::Member)),
            granted: vec![],
        };

        assert!(store.authorize_create(&admin, "people", "people", "household").unwrap());
        assert!(!store.authorize_create(&member, "people", "people", "household").unwrap());
        assert!(store.authorize_create(&member, "grocery_items", "grocery_items", "household").unwrap());
        assert!(store.authorize_create(&member, "grocery_items", "grocery_items", "people/sam").unwrap());
        assert!(!store.authorize_create(&member, "grocery_items", "grocery_items", "people/alex").unwrap());
        assert!(!store.authorize_create(&guest, "grocery_items", "grocery_items", "household").unwrap());
        assert_eq!(
            store.list_visibility_filter(&guest, "documents", "documents").unwrap(),
            VisibilityFilter::None
        );
        assert!(store
            .authorize_create(&app_for_member, "grocery_items", "grocery_items", "household")
            .unwrap());
        assert!(!store
            .authorize_create(&app_for_member, "documents", "documents", "household")
            .unwrap());
        assert!(!store.authorize_blob_upload(&app_for_member, "household").unwrap());
    }
}

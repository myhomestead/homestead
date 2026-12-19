//! Generic tri-state access & proposal policy bridge on [`Store`],
//! with Homestead's household role/owner defaults layered cleanly on top.
//!
//! Model:
//! - Every authorization check evaluates through [`crate::policy::Decision`]
//!   (`Allow`, `RequireProposal`, `Deny`).
//! - Scopes (`read`, `propose`, `extend`, `write`) and per-collection CEL rules
//!   (`CollectionPolicy`) combine via `Deny < RequireProposal < Allow`.
//! - Household defaults (Homestead preset):
//!   - **Admin**: full access to household records, their own private records, and `people`.
//!   - **Member**: read/write access to household records and their own private records;
//!     read-only access to `people`.
//!   - **Guest**: no direct collection or blob access (only published Guest Share surfaces).
//!   - **App / Agent (`Principal::App`)**: bounded by declared scopes intersected with
//!     any acting person's role/owner visibility and collection CEL policies.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::{Access, Principal, Role};
use crate::blob::Blob;
use crate::policy::{
    changed_fields_from_patch, evaluate_verb_policy, scope_decision_for_blob,
    scope_decision_for_record, scope_decision_for_schema, ActorContext, Decision,
    PolicyEvalContext,
};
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
    /// Collection has a custom `read.allow` CEL policy; filter candidate rows per record.
    FilterPolicy(ActorContext),
}

/// Whether an app's scopes allow `verb` directly (without requiring a proposal) on `app_collection`.
pub fn app_allows_record_verb(scopes: &[String], app_collection: &str, verb: RecordVerb) -> bool {
    scope_decision_for_record(scopes, app_collection, verb).is_allow()
}

/// Whether an app's scopes allow `access` (`Read` or `Write`) directly on blobs.
pub fn app_allows_blob(scopes: &[String], access: Access) -> bool {
    scope_decision_for_blob(scopes, access).is_allow()
}

fn role_allows_record(role: Role, target_collection: &str, verb: RecordVerb) -> bool {
    match role {
        Role::Admin => true,
        Role::Member => target_collection != "people" || verb == RecordVerb::Read,
        Role::Guest => false,
    }
}

fn principal_record_decision(
    who: &Principal,
    target_collection: &str,
    app_scope_collection: &str,
    verb: RecordVerb,
) -> Decision {
    match who {
        Principal::Person { role, .. } => {
            if role_allows_record(*role, target_collection, verb) {
                Decision::Allow
            } else {
                Decision::deny(format!(
                    "{} does not have permission on \"{target_collection}\"",
                    who.path()
                ))
            }
        }
        Principal::App { scopes, person, .. } => {
            if let Some((_, role)) = person {
                if !role_allows_record(*role, target_collection, verb) {
                    return Decision::deny(format!(
                        "{} does not have permission on \"{target_collection}\"",
                        who.path()
                    ));
                }
            }
            scope_decision_for_record(scopes, app_scope_collection, verb)
        }
        Principal::Share { .. } => {
            Decision::deny("shared pages can't access records directly")
        }
    }
}

fn principal_blob_decision(who: &Principal, access: Access) -> Decision {
    match who {
        Principal::Person { role, .. } => {
            if matches!(role, Role::Admin | Role::Member) {
                Decision::Allow
            } else {
                Decision::deny("guests can't access blobs directly")
            }
        }
        Principal::App { scopes, person, .. } => {
            if let Some((_, role)) = person {
                if !matches!(role, Role::Admin | Role::Member) {
                    return Decision::deny("guests can't access blobs directly");
                }
            }
            scope_decision_for_blob(scopes, access)
        }
        Principal::Share { .. } => Decision::deny("shared pages can't access blobs directly"),
    }
}

impl Store {
    /// Resolves a [`Principal`] into a server-verified [`ActorContext`] for policy evaluation.
    pub fn actor_context(&self, who: &Principal) -> Result<ActorContext> {
        let is_agent = match who {
            Principal::App { id, .. } => self.is_agent_app(id)?,
            _ => false,
        };
        Ok(ActorContext::from_principal(who, is_agent))
    }

    /// Evaluates the full tri-state policy (`Allow | RequireProposal | Deny`) for an
    /// action on an existing `record` in `target_collection`.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_record_policy(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
        input: Option<&Value>,
    ) -> Result<Decision> {
        if !who.can_see_owner(&record.owner) {
            return Ok(Decision::deny("record owner is not visible to caller"));
        }
        let base = principal_record_decision(who, target_collection, app_scope_collection, verb);
        if base.is_deny() {
            return Ok(base);
        }
        let coll = match self.collection(target_collection) {
            Ok(c) => c,
            Err(_) => return Ok(base),
        };
        if coll.policy.is_none() {
            return Ok(base);
        }
        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(who)?;
                &owned_actor
            }
        };
        let rec_json = record.to_json();
        let changed = input.map(changed_fields_from_patch).unwrap_or_default();
        let policy_decision = evaluate_verb_policy(
            coll.policy.as_ref(),
            verb,
            &PolicyEvalContext {
                actor,
                record: Some(&rec_json),
                input,
                changed_fields: &changed,
            },
        )?;
        Ok(base.combine(policy_decision))
    }

    /// Evaluates the full tri-state policy for creating a record in `target_collection`.
    pub fn evaluate_create_policy(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        owner: &str,
        input: &Value,
    ) -> Result<Decision> {
        if !who.can_see_owner(owner) {
            return Ok(Decision::deny("owner is not visible to caller"));
        }
        let base = principal_record_decision(
            who,
            target_collection,
            app_scope_collection,
            RecordVerb::Create,
        );
        if base.is_deny() {
            return Ok(base);
        }
        let coll = match self.collection(target_collection) {
            Ok(c) => c,
            Err(_) => return Ok(base),
        };
        if coll.policy.is_none() {
            return Ok(base);
        }
        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(who)?;
                &owned_actor
            }
        };
        let policy_decision = evaluate_verb_policy(
            coll.policy.as_ref(),
            RecordVerb::Create,
            &PolicyEvalContext {
                actor,
                record: None,
                input: Some(input),
                changed_fields: &[],
            },
        )?;
        Ok(base.combine(policy_decision))
    }

    /// Evaluates the tri-state policy for schema reads or mutations (`schema:read|propose|write`).
    pub fn evaluate_schema_policy(&self, who: &Principal, write: bool) -> Decision {
        match who {
            Principal::Person {
                role: Role::Admin, ..
            } => Decision::Allow,
            Principal::Person {
                role: Role::Member, ..
            } => {
                if write {
                    Decision::deny("only admins can modify schemas")
                } else {
                    Decision::Allow
                }
            }
            Principal::Person {
                role: Role::Guest, ..
            }
            | Principal::Share { .. } => Decision::deny("guests cannot access schemas"),
            Principal::App { scopes, person, .. } => {
                if matches!(person, Some((_, Role::Guest))) {
                    return Decision::deny("guests cannot access schemas");
                }
                if write && matches!(person, Some((_, Role::Member))) {
                    return Decision::deny("only admins can modify schemas");
                }
                scope_decision_for_schema(scopes, write)
            }
        }
    }

    /// Evaluates the tri-state policy for blob access (`blobs:read|propose|write`).
    pub fn evaluate_blob_policy(
        &self,
        who: &Principal,
        blob: Option<&Blob>,
        owner: Option<&str>,
        access: Access,
    ) -> Decision {
        if let Some(b) = blob {
            if !who.can_see_owner(&b.owner) {
                return Decision::deny("blob owner is not visible to caller");
            }
        }
        if let Some(o) = owner {
            if !who.can_see_owner(o) {
                return Decision::deny("blob owner is not visible to caller");
            }
        }
        principal_blob_decision(who, access)
    }

    /// Checks whether `who` can perform `verb` directly on an existing `record` in `target_collection`.
    pub fn authorize_record(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
    ) -> Result<bool> {
        Ok(self
            .evaluate_record_policy(
                who,
                None,
                target_collection,
                app_scope_collection,
                record,
                verb,
                None,
            )?
            .is_allow())
    }

    /// Checks whether `who` can create a record directly in `target_collection` with `owner`.
    pub fn authorize_create(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        owner: &str,
    ) -> Result<bool> {
        Ok(self
            .evaluate_create_policy(
                who,
                None,
                target_collection,
                app_scope_collection,
                owner,
                &serde_json::json!({}),
            )?
            .is_allow())
    }

    /// Computes the visibility filter for listing `target_collection`.
    pub fn list_visibility_filter(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
    ) -> Result<VisibilityFilter> {
        let base = principal_record_decision(
            who,
            target_collection,
            app_scope_collection,
            RecordVerb::Read,
        );
        if base.is_deny() {
            return Ok(VisibilityFilter::None);
        }
        if let Ok(coll) = self.collection(target_collection) {
            if coll
                .policy
                .as_ref()
                .is_some_and(crate::policy::CollectionPolicy::has_custom_read_allow)
            {
                return Ok(VisibilityFilter::FilterPolicy(self.actor_context(who)?));
            }
        }
        Ok(VisibilityFilter::All)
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
        let base = principal_record_decision(
            who,
            target_collection,
            app_scope_collection,
            RecordVerb::Read,
        );
        if base.is_deny() {
            return Ok(false);
        }
        if let Ok(coll) = self.collection(target_collection) {
            if coll
                .policy
                .as_ref()
                .is_some_and(crate::policy::CollectionPolicy::has_custom_read_allow)
            {
                let actor = self.actor_context(who)?;
                let d = evaluate_verb_policy(
                    coll.policy.as_ref(),
                    RecordVerb::Read,
                    &PolicyEvalContext {
                        actor: &actor,
                        record: Some(snapshot),
                        input: None,
                        changed_fields: &[],
                    },
                )?;
                return Ok(d.is_allow());
            }
        }
        Ok(true)
    }

    /// True if `who` is allowed to read or delete `blob` directly.
    pub fn authorize_blob(&self, who: &Principal, blob: &Blob, access: Access) -> Result<bool> {
        Ok(self
            .evaluate_blob_policy(who, Some(blob), None, access)
            .is_allow())
    }

    /// True if `who` is allowed to upload a new blob with `owner`.
    pub fn authorize_blob_upload(&self, who: &Principal, owner: &str) -> Result<bool> {
        Ok(self
            .evaluate_blob_policy(who, None, Some(owner), Access::Write)
            .is_allow())
    }

    /// Lists blobs visible to `who`.
    pub fn visible_blobs(&self, who: &Principal, limit: i64) -> Result<Vec<Blob>> {
        if !principal_blob_decision(who, Access::Read).is_allow() {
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

        assert!(store
            .authorize_create(&admin, "people", "people", "household")
            .unwrap());
        assert!(!store
            .authorize_create(&member, "people", "people", "household")
            .unwrap());
        assert!(store
            .authorize_create(&member, "grocery_items", "grocery_items", "household")
            .unwrap());
        assert!(store
            .authorize_create(&member, "grocery_items", "grocery_items", "people/sam")
            .unwrap());
        assert!(!store
            .authorize_create(&member, "grocery_items", "grocery_items", "people/alex")
            .unwrap());
        assert!(!store
            .authorize_create(&guest, "grocery_items", "grocery_items", "household")
            .unwrap());
        assert_eq!(
            store
                .list_visibility_filter(&guest, "documents", "documents")
                .unwrap(),
            VisibilityFilter::None
        );
        assert!(store
            .authorize_create(
                &app_for_member,
                "grocery_items",
                "grocery_items",
                "household"
            )
            .unwrap());
        assert!(!store
            .authorize_create(&app_for_member, "documents", "documents", "household")
            .unwrap());
        assert!(!store
            .authorize_blob_upload(&app_for_member, "household")
            .unwrap());
    }
}

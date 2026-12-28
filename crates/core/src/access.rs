//! Unified v2 tri-state access & proposal policy engine on [`Store`].
//!
//! Evaluation order for every record action:
//! 1. Caller coarse capability (`Principal::Share` denied; `Principal::App` outer scopes ceiling).
//! 2. Token-level `cel_constraint` (attenuated/constrained tokens).
//! 3. Active `grants` matching `actor.principal` (and client `deny`/`require_proposal` grants).
//!    Explicit `deny` grant always wins immediately.
//! 4. Collection `CollectionPolicy` v2 (`deny`, `allow` / `default_posture`, `require_proposal`)
//!    OR default household role/owner/grant posture when no custom policy is set.
//! 5. Field-level `write` and `require_proposal` rules on touched fields (and `read` redaction on reads).

use std::collections::{BTreeSet, HashSet};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::auth::{Access, Principal};
use crate::blob::Blob;
use crate::grants::{
    evaluate_grants_for_resource_conn, grant_eval_to_decision, has_allow_grant_for_conn,
};
use crate::merge;
use crate::policy::{
    changed_fields_from_patch, eval_policy_condition, evaluate_compiled_field_writes,
    evaluate_compiled_verb_policy, redact_record_json, scope_decision_for_blob,
    scope_decision_for_record, scope_decision_for_schema, verb_word, ActorContext,
    CompiledCollectionPolicy, Decision, DefaultPosture, PolicyEvalContext, PolicyExplainResult,
    PolicyExplainStep,
};
use crate::schema::owners_match;
use crate::store::{get_row_by_path, Resource, Store};
use crate::{Error, Result};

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

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Self::Read),
            "create" => Ok(Self::Create),
            "extend" => Ok(Self::Extend),
            "update" => Ok(Self::Update),
            "delete" => Ok(Self::Delete),
            other => Err(Error::invalid(format!(
                "unknown verb \"{other}\" (expected read, create, extend, update, or delete)"
            ))),
        }
    }
}

/// Collection-level visibility filter for `Store::list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VisibilityFilter {
    /// Caller may list all owner-visible records without per-row CEL/grant/field evaluation.
    #[default]
    All,
    /// Caller has no access to records in this collection.
    None,
    /// Full v2 policy, grant, token-constraint, and field-redaction evaluation with SQL pushdown.
    FilterPolicy {
        actor: Box<ActorContext>,
        /// True when caller has admin baseline visibility (no owner filter needed unless policy restricts).
        admin_unrestricted: bool,
        /// Optional SQL pushdown list of owners (`owner IN (...) OR EXISTS(grant)`). `None` scans all rows.
        pushdown_owners: Option<Vec<String>>,
        /// Subjects to check in the SQL grant pushdown subquery.
        grant_subjects: Vec<String>,
    },
}

/// Input for `POST /v1/policies:explain` dry-run simulation.
#[derive(Debug, Clone, Deserialize)]
pub struct ExplainPolicyInput {
    /// Actor path to simulate: `"users/{id}"`, `"apps/{id}"`, `"apps/{id}@{user_id}"`, or omitted/`"self"` for the caller.
    #[serde(default)]
    pub actor: String,
    /// Verb to test: `"read"`, `"create"`, `"update"`, `"extend"`, or `"delete"`.
    pub verb: String,
    /// Target resource (`"{collection}/{id}"`) or collection (`"{collection}"`, for `create`).
    pub resource: String,
    /// Optional proposed request payload (for `create` / `update` / `next.*` / field write checks).
    #[serde(default)]
    pub input: Option<Value>,
}

/// Whether an app's scopes allow `verb` directly (without requiring a proposal) on `app_collection`.
pub fn app_allows_record_verb(scopes: &[String], app_collection: &str, verb: RecordVerb) -> bool {
    scope_decision_for_record(scopes, app_collection, verb).is_allow()
}

/// Effective coarse access level a principal has on `collection`:
/// `"write"`, `"propose"`, `"extend"`, `"read"`, or `"none"`.
pub fn effective_collection_access_level(who: &Principal, collection: &str) -> &'static str {
    match who {
        Principal::Anonymous => "none",
        Principal::Superuser { .. } => "write",
        Principal::User { .. } => {
            if collection == "users" {
                "read"
            } else {
                "write"
            }
        }
        Principal::App { scopes, .. } => {
            if scope_decision_for_record(scopes, collection, RecordVerb::Create).is_allow() {
                "write"
            } else if matches!(
                scope_decision_for_record(scopes, collection, RecordVerb::Create),
                Decision::RequireProposal { .. }
            ) {
                "propose"
            } else if scope_decision_for_record(scopes, collection, RecordVerb::Extend).is_allow() {
                "extend"
            } else if scope_decision_for_record(scopes, collection, RecordVerb::Read).is_allow() {
                "read"
            } else {
                "none"
            }
        }
    }
}

/// Returns true when an `explain_policy` request targets the caller themselves
/// (omitted/`""`, `"self"`, or matching `who.path()`, `actor.principal`, or `actor.client`).
pub fn is_self_explain(who: &Principal, actor: &ActorContext, requested_actor: &str) -> bool {
    let trimmed = requested_actor.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("self") {
        return true;
    }
    if trimmed == who.path() || trimmed == actor.principal {
        return true;
    }
    if let Some(client) = actor.client.as_deref() {
        if trimmed == client {
            return true;
        }
        if let Some(user) = actor.user.as_deref() {
            if let Some(uid) = user.strip_prefix("users/").or_else(|| user.strip_prefix("superusers/")) {
                if trimmed == format!("{client}@{uid}") {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether an app's scopes allow `access` (`Read` or `Write`) directly on blobs.
pub fn app_allows_blob(scopes: &[String], access: Access) -> bool {
    scope_decision_for_blob(scopes, access).is_allow()
}

/// Outer coarse capability decision (apps are strictly bounded by their declared scopes;
/// shared pages have no direct API access).
fn coarse_capability_decision(
    who: &Principal,
    app_scope_collection: &str,
    verb: RecordVerb,
) -> Decision {
    match who {
        Principal::Anonymous | Principal::Superuser { .. } | Principal::User { .. } => {
            Decision::Allow
        }
        Principal::App { scopes, .. } => {
            scope_decision_for_record(scopes, app_scope_collection, verb)
        }
    }
}

/// Default role check (for when no explicit `allow` policy or grant overrides it).
fn baseline_role_allows(who: &Principal, target_collection: &str, verb: RecordVerb) -> bool {
    match who {
        Principal::Anonymous => false,
        Principal::Superuser { .. } => true,
        Principal::User { .. } => target_collection != "users" || verb == RecordVerb::Read,
        Principal::App { user: Some(u), .. } => {
            if u.is_superuser {
                true
            } else {
                target_collection != "users" || verb == RecordVerb::Read
            }
        }
        Principal::App { user: None, .. } => true,
    }
}

/// Default owner visibility (superuser sees all; others see `can_see_owner` OR group/principal match).
fn baseline_owner_visible(who: &Principal, actor: &ActorContext, owner: &str) -> bool {
    if !actor.is_authenticated {
        return false;
    }
    who.can_see_owner(owner) || owners_match(owner, &actor.principal, &actor.groups)
}

fn principal_blob_decision(who: &Principal, access: Access) -> Decision {
    match who {
        Principal::Anonymous => Decision::deny("authentication required"),
        Principal::Superuser { .. } | Principal::User { .. } => Decision::Allow,
        Principal::App { scopes, .. } => scope_decision_for_blob(scopes, access),
    }
}

fn pushdown_owner_list(who: &Principal, actor: &ActorContext) -> Option<Vec<String>> {
    if !actor.is_authenticated {
        return Some(Vec::new());
    }
    if matches!(who, Principal::Superuser { .. }) {
        return None;
    }
    let mut set: BTreeSet<String> = BTreeSet::new();
    if let Some(vis) = who.visible_owners() {
        for o in vis {
            set.insert(o);
        }
    }
    set.insert(actor.principal.clone());
    for g in &actor.groups {
        set.insert(g.clone());
        if g == "groups/household" {
            set.insert("household".into());
        }
    }
    Some(set.into_iter().collect())
}

fn grant_subject_list(actor: &ActorContext) -> Vec<String> {
    if !actor.is_authenticated {
        return Vec::new();
    }
    let mut subs = Vec::with_capacity(actor.groups.len() + 2);
    subs.push("*".into());
    subs.push(actor.principal.clone());
    for g in &actor.groups {
        subs.push(g.clone());
    }
    subs
}

fn compute_next_record(record: &Resource, input: &Value) -> Value {
    let mut base = record.to_json();
    if let Some(obj) = input.as_object() {
        let mut sanitized = Map::new();
        for (k, v) in obj {
            if matches!(
                k.as_str(),
                "path" | "id" | "created_by" | "create_time" | "update_time" | "delete_time" | "etag"
            ) {
                continue;
            }
            sanitized.insert(k.clone(), v.clone());
        }
        merge::apply(&mut base, &Value::Object(sanitized));
    }
    base
}

fn touched_fields_for_write(verb: RecordVerb, input: Option<&Value>) -> Vec<String> {
    let Some(inp) = input else {
        return Vec::new();
    };
    match verb {
        RecordVerb::Create => inp
            .as_object()
            .map(|o| {
                o.keys()
                    .filter(|k| {
                        !matches!(
                            k.as_str(),
                            "path"
                                | "id"
                                | "created_by"
                                | "create_time"
                                | "update_time"
                                | "delete_time"
                                | "etag"
                        )
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
        RecordVerb::Update | RecordVerb::Extend => changed_fields_from_patch(inp),
        RecordVerb::Read | RecordVerb::Delete => Vec::new(),
    }
}

fn collection_key_for_grant_path(res_path: &str) -> String {
    if let Ok(p) = crate::paths::parse_resource_path(res_path) {
        return p.collection;
    }
    if let Ok(p) = crate::paths::parse_collection_path(res_path, false) {
        return p.collection;
    }
    res_path.to_string()
}

fn make_ref_resolver<'a>(conn: &'a Connection) -> impl Fn(&str) -> Option<Value> + 'a {
    move |path: &str| {
        if path.starts_with("blobs/") {
            return None;
        }
        let parsed = crate::paths::parse_resource_path(path).ok()?;
        get_row_by_path(conn, &parsed.full_path())
            .ok()
            .map(|r| r.to_json())
    }
}

/// Evaluates read visibility for a single row during `Store::list` using an open connection.
/// Returns `(allowed, optional_grant_allowed_fields)`.
pub(crate) fn eval_list_row_read_conn(
    conn: &Connection,
    actor: &ActorContext,
    admin_unrestricted: bool,
    collection: &str,
    compiled: Option<&CompiledCollectionPolicy>,
    rec: &Resource,
) -> Result<(bool, Option<HashSet<String>>)> {
    let rec_json = rec.to_json();
    let ref_resolver = make_ref_resolver(conn);
    let base_ctx = PolicyEvalContext {
        actor,
        record: Some(&rec_json),
        next: None,
        input: None,
        changed_fields: &[],
        ref_resolver: Some(&ref_resolver),
        grant_checker: None,
    };

    // Unauthenticated callers can only read rows when the collection defines an explicit
    // `read.allow` CEL rule (never via grants, default_posture, or baseline).
    if !actor.is_authenticated {
        if collection == "users" {
            return Ok((false, None));
        }
        let Some(comp) = compiled else {
            return Ok((false, None));
        };
        if comp.for_verb(RecordVerb::Read).allow.is_none() {
            return Ok((false, None));
        }
        let d = evaluate_compiled_verb_policy(comp, RecordVerb::Read, &base_ctx, None);
        return Ok((d.is_allow(), None));
    }

    // 1. Token cel_constraint.
    if let Some(expr) = actor.token_constraint.as_deref() {
        if !eval_policy_condition(expr, &base_ctx)? {
            return Ok((false, None));
        }
    }

    // 2. Active grants.
    let grant_eval = evaluate_grants_for_resource_conn(
        conn,
        actor,
        &rec.path(),
        collection,
        RecordVerb::Read,
        &base_ctx,
    )?;
    if grant_eval.deny_reason.is_some() {
        return Ok((false, None));
    }
    let has_grant_read =
        grant_eval.allow_grant_id.is_some() || grant_eval.require_proposal_reason.is_some();

    let grant_checker = |res_path: &str, verb_s: &str| -> bool {
        let Ok(v) = RecordVerb::parse(verb_s) else {
            return false;
        };
        let c = collection_key_for_grant_path(res_path);
        has_allow_grant_for_conn(conn, actor, res_path, &c, v, &base_ctx)
    };
    let full_ctx = PolicyEvalContext {
        actor,
        record: Some(&rec_json),
        next: None,
        input: None,
        changed_fields: &[],
        ref_resolver: Some(&ref_resolver),
        grant_checker: Some(&grant_checker),
    };

    // 3. Collection policy OR default household baseline.
    let allowed_without_grant;
    if let Some(comp) = compiled {
        let vp = comp.for_verb(RecordVerb::Read);
        if comp.default_posture.is_some() || vp.has_any() {
            let d = evaluate_compiled_verb_policy(comp, RecordVerb::Read, &full_ctx, None);
            if !d.is_allow() {
                return Ok((false, None));
            }
            if vp.allow.is_none() && comp.default_posture.is_none() {
                // Only `deny` was present on read; still verify baseline owner/role/grant visibility.
                let role_ok = actor.role.as_deref() != Some("guest");
                let owner_ok = admin_unrestricted
                    || owners_match(&rec.owner, &actor.principal, &actor.groups);
                let baseline_ok = role_ok && owner_ok;
                if !baseline_ok && !has_grant_read {
                    return Ok((false, None));
                }
                allowed_without_grant = baseline_ok;
            } else {
                // Check if owner/policy granted access independently of a field-scoped grant.
                allowed_without_grant =
                    owners_match(&rec.owner, &actor.principal, &actor.groups) || actor.is_admin_group();
            }
        } else {
            let role_ok = actor.role.as_deref() != Some("guest");
            let owner_ok = admin_unrestricted
                || owners_match(&rec.owner, &actor.principal, &actor.groups);
            let baseline_ok = role_ok && owner_ok;
            if !baseline_ok && !has_grant_read {
                return Ok((false, None));
            }
            allowed_without_grant = baseline_ok;
        }
    } else {
        let role_ok = actor.role.as_deref() != Some("guest");
        let owner_ok =
            admin_unrestricted || owners_match(&rec.owner, &actor.principal, &actor.groups);
        let baseline_ok = role_ok && owner_ok;
        if !baseline_ok && !has_grant_read {
            return Ok((false, None));
        }
        allowed_without_grant = baseline_ok;
    }

    let restricted_fields = if !allowed_without_grant {
        grant_eval.allowed_fields
    } else {
        None
    };
    Ok((true, restricted_fields))
}

/// Applies field-level read redaction (from `compiled.fields` and/or a field-scoped grant)
/// directly to `rec.data`. Returns `true` if at least one field was removed.
pub(crate) fn redact_resource_in_place_conn(
    conn: &Connection,
    actor: &ActorContext,
    compiled: Option<&CompiledCollectionPolicy>,
    grant_allowed_fields: Option<&HashSet<String>>,
    rec: &mut Resource,
) -> bool {
    let mut removed = false;
    if let Some(allowed) = grant_allowed_fields {
        let before = rec.data.len();
        rec.data.retain(|k, _| allowed.contains(k));
        if rec.data.len() < before {
            removed = true;
        }
    }
    if let Some(comp) = compiled {
        if !comp.fields.is_empty() {
            let rec_json = rec.to_json();
            let ref_resolver = make_ref_resolver(conn);
            let ctx = PolicyEvalContext {
                actor,
                record: Some(&rec_json),
                next: None,
                input: None,
                changed_fields: &[],
                ref_resolver: Some(&ref_resolver),
                grant_checker: None,
            };
            let mut val = Value::Object(rec.data.clone());
            let redacted = redact_record_json(comp, &mut val, &ctx, None);
            if !redacted.is_empty() {
                if let Value::Object(map) = val {
                    rec.data = map;
                }
                removed = true;
            }
        }
    }
    removed
}

impl Store {
    /// Resolves a [`Principal`] into a server-verified [`ActorContext`] with cached transitive groups.
    pub fn actor_context(&self, who: &Principal) -> Result<ActorContext> {
        if who.is_anonymous() {
            return Ok(ActorContext::from_principal(who, false));
        }
        let is_agent = match who {
            Principal::App { id, .. } => self.is_agent_app(id)?,
            _ => false,
        };
        let mut actor = ActorContext::from_principal(who, is_agent);

        let mut merged_groups: BTreeSet<String> = actor.groups.iter().cloned().collect();
        if let Ok(db_groups) = self.resolve_groups(&actor.principal) {
            for g in db_groups {
                merged_groups.insert(g);
            }
        }
        let client_groups = match actor.client.as_deref() {
            Some(c) => self.resolve_groups(c).unwrap_or_default(),
            None => Vec::new(),
        };
        actor = actor.with_resolved_groups(merged_groups.into_iter().collect(), client_groups);
        Ok(actor)
    }
}

/// Resolves an [`ActorContext`] (including transitive groups) on an existing SQLite connection/tx.
pub(crate) fn actor_context_conn(
    conn: &rusqlite::Connection,
    who: &Principal,
) -> Result<ActorContext> {
    if who.is_anonymous() {
        return Ok(ActorContext::from_principal(who, false));
    }
    let is_agent = match who {
        Principal::App { id, .. } => !crate::auth::is_non_agent_app_conn(conn, id)?,
        _ => false,
    };
    let mut actor = ActorContext::from_principal(who, is_agent);
    let mut merged_groups: BTreeSet<String> = actor.groups.iter().cloned().collect();
    if let Ok(db_groups) = crate::groups::resolve_groups_conn(conn, &actor.principal) {
        for g in db_groups {
            merged_groups.insert(g);
        }
    }
    let client_groups = match actor.client.as_deref() {
        Some(c) => crate::groups::resolve_groups_conn(conn, c).unwrap_or_default(),
        None => Vec::new(),
    };
    actor = actor.with_resolved_groups(merged_groups.into_iter().collect(), client_groups);
    Ok(actor)
}

impl Store {

    /// True when `collection` exists, is not the protected `users` collection, and defines
    /// an explicit CEL `allow` rule for `verb` (making opt-in anonymous evaluation eligible).
    pub fn collection_has_verb_allow(&self, collection: &str, verb: RecordVerb) -> Result<bool> {
        if collection == "users" {
            return Ok(false);
        }
        if self.collection(collection).is_err() {
            return Ok(false);
        }
        Ok(self
            .compiled_policy(collection)?
            .as_deref()
            .is_some_and(|c| c.for_verb(verb).allow.is_some()))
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
        let (decision, _) = self.evaluate_record_policy_internal(
            who,
            actor_override,
            target_collection,
            app_scope_collection,
            record,
            verb,
            input,
            None,
        )?;
        Ok(decision)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_record_policy_internal(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
        input: Option<&Value>,
        mut trace: Option<&mut Vec<PolicyExplainStep>>,
    ) -> Result<(Decision, Option<HashSet<String>>)> {
        // 1. Coarse capability ceiling (app scopes, share ban).
        let coarse = coarse_capability_decision(who, app_scope_collection, verb);
        if let Some(t) = trace.as_deref_mut() {
            t.push(PolicyExplainStep {
                layer: "capability_scopes".into(),
                rule: format!("scope check on {app_scope_collection}:{}", verb_word(verb)),
                result: decision_label(&coarse).into(),
                field: None,
            });
        }
        if coarse.is_deny() {
            return Ok((coarse, None));
        }

        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(who)?;
                &owned_actor
            }
        };

        // Direct human superusers bypass collection/record policies & grants.
        if actor.is_superuser && !actor.is_agent {
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "superuser".into(),
                    rule: "isolated operator superuser bypass".into(),
                    result: "allow".into(),
                    field: None,
                });
            }
            return Ok((Decision::Allow, None));
        }

        let compiled = self.compiled_policy(target_collection)?;
        let rec_json = record.to_json();
        let next_json = if matches!(verb, RecordVerb::Update | RecordVerb::Extend) {
            input.map(|inp| compute_next_record(record, inp))
        } else {
            None
        };
        let touched = touched_fields_for_write(verb, input);

        let conn = self.conn();
        let mut guardrail_proposal_reason: Option<String> = None;
        if actor.is_agent {
            let outcome = crate::guardrails::check_agent_guardrails_conn(
                &conn,
                actor,
                verb != RecordVerb::Read,
                verb == RecordVerb::Delete,
            )?;
            match outcome {
                crate::guardrails::GuardrailOutcome::Allow => {}
                crate::guardrails::GuardrailOutcome::Paused(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                        return Ok((Decision::deny(msg), None));
                    }
                    return Err(Error::Problem {
                        status: 503,
                        title: "Agents paused".into(),
                        detail: msg,
                        field_errors: None,
                    });
                }
                crate::guardrails::GuardrailOutcome::RateLimited(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                        return Ok((Decision::deny(msg), None));
                    }
                    return Err(Error::ResourceExhausted(msg));
                }
                crate::guardrails::GuardrailOutcome::Deny(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                    }
                    return Ok((Decision::deny(msg), None));
                }
                crate::guardrails::GuardrailOutcome::RequireProposal(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "require_proposal".into(),
                            field: None,
                        });
                    }
                    guardrail_proposal_reason = Some(msg);
                }
            }
        }
        let ref_resolver = make_ref_resolver(&conn);
        let base_ctx = PolicyEvalContext {
            actor,
            record: Some(&rec_json),
            next: next_json.as_ref(),
            input,
            changed_fields: &touched,
            ref_resolver: Some(&ref_resolver),
            grant_checker: None,
        };

        // Unauthenticated callers require an explicit verb `allow` CEL rule on a non-`users`
        // collection (never grants, default_posture, or baseline).
        if !actor.is_authenticated {
            if target_collection == "users" {
                return Ok((Decision::deny("authentication required"), None));
            }
            let Some(comp) = compiled.as_deref() else {
                return Ok((Decision::deny("authentication required"), None));
            };
            if comp.for_verb(verb).allow.is_none() {
                return Ok((Decision::deny("authentication required"), None));
            }
            let mut decision =
                evaluate_compiled_verb_policy(comp, verb, &base_ctx, trace.as_deref_mut());
            if decision.is_deny() {
                return Ok((decision, None));
            }
            if matches!(verb, RecordVerb::Update | RecordVerb::Extend) {
                let field_dec =
                    evaluate_compiled_field_writes(comp, &touched, &base_ctx, trace);
                decision = decision.combine(field_dec);
            }
            return Ok((decision, None));
        }

        // 2. Token-level `cel_constraint`.
        if let Some(expr) = actor.token_constraint.as_deref() {
            let ok = eval_policy_condition(expr, &base_ctx)?;
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "token_constraint".into(),
                    rule: expr.to_string(),
                    result: if ok { "allow" } else { "deny" }.into(),
                    field: None,
                });
            }
            if !ok {
                return Ok((Decision::deny("denied by token cel_constraint"), None));
            }
        }

        // 3. Active grants on this record / collection / `*`.
        let grant_eval = evaluate_grants_for_resource_conn(
            &conn,
            actor,
            &record.path(),
            target_collection,
            verb,
            &base_ctx,
        )?;
        if let Some(reason) = &grant_eval.deny_reason {
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "grants".into(),
                    rule: reason.clone(),
                    result: "deny".into(),
                    field: None,
                });
            }
            return Ok((Decision::deny(reason.clone()), None));
        }
        let grant_dec = grant_eval_to_decision(&grant_eval);
        if let (Some(t), Some(gd)) = (trace.as_deref_mut(), &grant_dec) {
            let rule = grant_eval
                .require_proposal_reason
                .as_deref()
                .or(grant_eval.allow_grant_id.as_deref())
                .unwrap_or("grant")
                .to_string();
            t.push(PolicyExplainStep {
                layer: "grants".into(),
                rule,
                result: decision_label(gd).into(),
                field: None,
            });
        }

        let grant_checker = |res_path: &str, verb_s: &str| -> bool {
            let Ok(v) = RecordVerb::parse(verb_s) else {
                return false;
            };
            let c = collection_key_for_grant_path(res_path);
            has_allow_grant_for_conn(&conn, actor, res_path, &c, v, &base_ctx)
        };
        let full_ctx = PolicyEvalContext {
            actor,
            record: Some(&rec_json),
            next: next_json.as_ref(),
            input,
            changed_fields: &touched,
            ref_resolver: Some(&ref_resolver),
            grant_checker: Some(&grant_checker),
        };

        // 4. CollectionPolicy v2 OR default household baseline.
        let mut decision = coarse;
        let mut allowed_without_grant = false;

        let has_explicit_row_gate = compiled.as_deref().is_some_and(|c| {
            c.default_posture.is_some() || c.for_verb(verb).allow.is_some()
        });

        if let Some(comp) = compiled.as_deref() {
            let row_dec = evaluate_compiled_verb_policy(comp, verb, &full_ctx, trace.as_deref_mut());
            decision = decision.combine(row_dec);
            if decision.is_deny() {
                return Ok((decision, None));
            }
        }

        if has_explicit_row_gate {
            allowed_without_grant = baseline_owner_visible(who, actor, &record.owner);
        } else {
            let role_ok = baseline_role_allows(who, target_collection, verb);
            let owner_ok = baseline_owner_visible(who, actor, &record.owner);
            let next_owner_ok = next_json
                .as_ref()
                .and_then(|n| n.get("owner"))
                .and_then(Value::as_str)
                .is_none_or(|no| baseline_owner_visible(who, actor, no));
            let base_ok = role_ok && owner_ok && next_owner_ok;
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "household_baseline".into(),
                    rule: format!("role_ok={role_ok}, owner_ok={owner_ok}"),
                    result: if base_ok {
                        "allow"
                    } else if grant_dec.is_some() {
                        "grant_fallback"
                    } else {
                        "deny"
                    }
                    .into(),
                    field: None,
                });
            }
            if base_ok {
                allowed_without_grant = true;
            } else if let Some(gd) = &grant_dec {
                decision = decision.combine(gd.clone());
            } else {
                return Ok((
                    Decision::deny(format!(
                        "{} does not have {} access to {}",
                        actor.principal,
                        verb_word(verb),
                        record.path()
                    )),
                    None,
                ));
            }
        }

        // A `require_proposal` grant downgrades even an owner's direct allow!
        if let Some(reason) = &grant_eval.require_proposal_reason {
            decision = decision.combine(Decision::require_proposal(reason.clone()));
        }

        // Enforce field-restricted grants on writes when access comes solely from the grant.
        if !allowed_without_grant {
            if let Some(allowed_fields) = &grant_eval.allowed_fields {
                if matches!(verb, RecordVerb::Update | RecordVerb::Extend) {
                    for f in &touched {
                        if !allowed_fields.contains(f) {
                            return Ok((
                                Decision::deny(format!(
                                    "grant does not permit modifying field \"{f}\""
                                )),
                                None,
                            ));
                        }
                    }
                }
            }
        }

        // 5. Field-level `write` & `require_proposal` rules.
        if matches!(verb, RecordVerb::Update | RecordVerb::Extend) {
            if let Some(comp) = compiled.as_deref() {
                let field_dec = evaluate_compiled_field_writes(
                    comp,
                    &touched,
                    &full_ctx,
                    trace,
                );
                decision = decision.combine(field_dec);
            }
        }

        if let Some(reason) = guardrail_proposal_reason {
            decision = decision.combine(Decision::require_proposal(reason));
        }

        let restricted_read_fields = if !allowed_without_grant {
            grant_eval.allowed_fields
        } else {
            None
        };
        Ok((decision, restricted_read_fields))
    }

    /// Evaluates the full tri-state policy for creating a top-level record in `target_collection`.
    pub fn evaluate_create_policy(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        owner: &str,
        input: &Value,
    ) -> Result<Decision> {
        self.evaluate_create_policy_in_parent(
            who,
            actor_override,
            target_collection,
            app_scope_collection,
            "",
            owner,
            input,
        )
    }

    /// Evaluates the full tri-state policy for creating a record inside `parent`
    /// (`""` for top-level, `"projects/pr1"` for nested).
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_create_policy_in_parent(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        parent: &str,
        owner: &str,
        input: &Value,
    ) -> Result<Decision> {
        self.evaluate_create_policy_internal(
            who,
            actor_override,
            target_collection,
            app_scope_collection,
            parent,
            owner,
            input,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_create_policy_internal(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        parent: &str,
        owner: &str,
        input: &Value,
        mut trace: Option<&mut Vec<PolicyExplainStep>>,
    ) -> Result<Decision> {
        let coarse = coarse_capability_decision(who, app_scope_collection, RecordVerb::Create);
        if let Some(t) = trace.as_deref_mut() {
            t.push(PolicyExplainStep {
                layer: "capability_scopes".into(),
                rule: format!("scope check on {app_scope_collection}:create"),
                result: decision_label(&coarse).into(),
                field: None,
            });
        }
        if coarse.is_deny() {
            return Ok(coarse);
        }

        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(who)?;
                &owned_actor
            }
        };

        if actor.is_superuser && !actor.is_agent {
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "superuser".into(),
                    rule: "isolated operator superuser bypass".into(),
                    result: "allow".into(),
                    field: None,
                });
            }
            return Ok(Decision::Allow);
        }

        let mut next_obj = input.clone();
        if let Some(map) = next_obj.as_object_mut() {
            if let Ok(coll) = self.collection(target_collection) {
                coll.apply_defaults(map);
            }
            map.entry("owner".to_string())
                .or_insert_with(|| Value::String(owner.to_string()));
            if !parent.is_empty() {
                map.insert("parent".to_string(), Value::String(parent.to_string()));
            }
        }
        let touched = touched_fields_for_write(RecordVerb::Create, Some(input));
        let compiled = self.compiled_policy(target_collection)?;

        let conn = self.conn();
        let mut guardrail_proposal_reason: Option<String> = None;
        if actor.is_agent {
            let outcome =
                crate::guardrails::check_agent_guardrails_conn(&conn, actor, true, false)?;
            match outcome {
                crate::guardrails::GuardrailOutcome::Allow => {}
                crate::guardrails::GuardrailOutcome::Paused(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                        return Ok(Decision::deny(msg));
                    }
                    return Err(Error::Problem {
                        status: 503,
                        title: "Agents paused".into(),
                        detail: msg,
                        field_errors: None,
                    });
                }
                crate::guardrails::GuardrailOutcome::RateLimited(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                        return Ok(Decision::deny(msg));
                    }
                    return Err(Error::ResourceExhausted(msg));
                }
                crate::guardrails::GuardrailOutcome::Deny(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "deny".into(),
                            field: None,
                        });
                    }
                    return Ok(Decision::deny(msg));
                }
                crate::guardrails::GuardrailOutcome::RequireProposal(msg) => {
                    if let Some(t) = trace.as_deref_mut() {
                        t.push(PolicyExplainStep {
                            layer: "agent_guardrails".into(),
                            rule: msg.clone(),
                            result: "require_proposal".into(),
                            field: None,
                        });
                    }
                    guardrail_proposal_reason = Some(msg);
                }
            }
        }
        let ref_resolver = make_ref_resolver(&conn);
        let base_ctx = PolicyEvalContext {
            actor,
            record: None,
            next: Some(&next_obj),
            input: Some(&next_obj),
            changed_fields: &touched,
            ref_resolver: Some(&ref_resolver),
            grant_checker: None,
        };

        // Unauthenticated creates require an explicit `create.allow` CEL rule on a non-`users`
        // collection (never grants, default_posture, or baseline).
        if !actor.is_authenticated {
            if target_collection == "users" {
                return Ok(Decision::deny("authentication required"));
            }
            let Some(comp) = compiled.as_deref() else {
                return Ok(Decision::deny("authentication required"));
            };
            if comp.for_verb(RecordVerb::Create).allow.is_none() {
                return Ok(Decision::deny("authentication required"));
            }
            let mut decision = evaluate_compiled_verb_policy(
                comp,
                RecordVerb::Create,
                &base_ctx,
                trace.as_deref_mut(),
            );
            if decision.is_deny() {
                return Ok(decision);
            }
            let field_dec =
                evaluate_compiled_field_writes(comp, &touched, &base_ctx, trace);
            decision = decision.combine(field_dec);
            return Ok(decision);
        }

        if let Some(expr) = actor.token_constraint.as_deref() {
            let ok = eval_policy_condition(expr, &base_ctx)?;
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "token_constraint".into(),
                    rule: expr.to_string(),
                    result: if ok { "allow" } else { "deny" }.into(),
                    field: None,
                });
            }
            if !ok {
                return Ok(Decision::deny("denied by token cel_constraint"));
            }
        }

        let grant_resource = if parent.is_empty() {
            target_collection.to_string()
        } else {
            format!(
                "{parent}/{}",
                crate::paths::collection_segment(target_collection)
            )
        };
        let grant_eval = evaluate_grants_for_resource_conn(
            &conn,
            actor,
            &grant_resource,
            target_collection,
            RecordVerb::Create,
            &base_ctx,
        )?;
        if let Some(reason) = &grant_eval.deny_reason {
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "grants".into(),
                    rule: reason.clone(),
                    result: "deny".into(),
                    field: None,
                });
            }
            return Ok(Decision::deny(reason.clone()));
        }
        let grant_dec = grant_eval_to_decision(&grant_eval);

        let grant_checker = |res_path: &str, verb_s: &str| -> bool {
            let Ok(v) = RecordVerb::parse(verb_s) else {
                return false;
            };
            let c = collection_key_for_grant_path(res_path);
            has_allow_grant_for_conn(&conn, actor, res_path, &c, v, &base_ctx)
        };
        let full_ctx = PolicyEvalContext {
            actor,
            record: None,
            next: Some(&next_obj),
            input: Some(&next_obj),
            changed_fields: &touched,
            ref_resolver: Some(&ref_resolver),
            grant_checker: Some(&grant_checker),
        };

        let mut decision = coarse;
        let has_explicit_row_gate = compiled.as_deref().is_some_and(|c| {
            c.default_posture.is_some() || c.for_verb(RecordVerb::Create).allow.is_some()
        });

        if let Some(comp) = compiled.as_deref() {
            let row_dec = evaluate_compiled_verb_policy(
                comp,
                RecordVerb::Create,
                &full_ctx,
                trace.as_deref_mut(),
            );
            decision = decision.combine(row_dec);
            if decision.is_deny() {
                return Ok(decision);
            }
        }

        if !has_explicit_row_gate {
            let role_ok = baseline_role_allows(who, target_collection, RecordVerb::Create);
            let owner_ok = baseline_owner_visible(who, actor, owner);
            if let Some(t) = trace.as_deref_mut() {
                t.push(PolicyExplainStep {
                    layer: "household_baseline".into(),
                    rule: format!("role_ok={role_ok}, owner_ok={owner_ok}"),
                    result: if role_ok && owner_ok {
                        "allow"
                    } else if grant_dec.is_some() {
                        "grant_fallback"
                    } else {
                        "deny"
                    }
                    .into(),
                    field: None,
                });
            }
            if !(role_ok && owner_ok) {
                if let Some(gd) = &grant_dec {
                    decision = decision.combine(gd.clone());
                } else {
                    return Ok(Decision::deny(format!(
                        "{} cannot create records in \"{target_collection}\" with owner \"{owner}\"",
                        actor.principal
                    )));
                }
            }
        }

        if let Some(reason) = &grant_eval.require_proposal_reason {
            decision = decision.combine(Decision::require_proposal(reason.clone()));
        }

        if let Some(comp) = compiled.as_deref() {
            let field_dec =
                evaluate_compiled_field_writes(comp, &touched, &full_ctx, trace);
            decision = decision.combine(field_dec);
        }

        if let Some(reason) = guardrail_proposal_reason {
            decision = decision.combine(Decision::require_proposal(reason));
        }

        Ok(decision)
    }

    /// Evaluates the tri-state policy for schema reads or mutations (`schema:read|propose|write`).
    pub fn evaluate_schema_policy(&self, who: &Principal, write: bool) -> Decision {
        match who {
            Principal::Anonymous => Decision::deny("authentication required"),
            Principal::Superuser { .. } => Decision::Allow,
            Principal::User { .. } => {
                if write {
                    Decision::deny("only superusers can modify schemas")
                } else {
                    Decision::Allow
                }
            }
            Principal::App { scopes, user, .. } => {
                if write && user.as_ref().is_some_and(|u| !u.is_superuser) {
                    return Decision::deny("only superusers can modify schemas");
                }
                scope_decision_for_schema(scopes, write)
            }
        }
    }

    /// Evaluates the tri-state policy for blob access (`blobs:read|propose|write` + grants).
    pub fn evaluate_blob_policy(
        &self,
        who: &Principal,
        blob: Option<&Blob>,
        owner: Option<&str>,
        access: Access,
    ) -> Decision {
        self.evaluate_blob_policy_with_actor(who, None, blob, owner, access)
    }

    /// Evaluates blob access policy using an optional pre-built [`ActorContext`]
    /// (e.g., with `is_agent = true` on the MCP channel).
    pub fn evaluate_blob_policy_with_actor(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        blob: Option<&Blob>,
        owner: Option<&str>,
        access: Access,
    ) -> Decision {
        let base = principal_blob_decision(who, access);
        if base.is_deny() {
            return base;
        }
        let owned_actor;
        let actor_opt = match actor_override {
            Some(a) => Some(a),
            None => match self.actor_context(who) {
                Ok(a) => {
                    owned_actor = a;
                    Some(&owned_actor)
                }
                Err(_) => None,
            },
        };
        if let Some(actor) = actor_opt {
            if actor.is_superuser && !actor.is_agent {
                return Decision::Allow;
            }
        }
        let verb = if access == Access::Read {
            RecordVerb::Read
        } else if blob.is_some() {
            RecordVerb::Delete
        } else {
            RecordVerb::Create
        };
        if let Some(b) = blob {
            if let Some(actor) = actor_opt {
                let b_json = serde_json::json!({
                    "path": b.path,
                    "id": b.id,
                    "owner": b.owner,
                });
                let ctx = PolicyEvalContext::simple(actor, Some(&b_json), None, &[]);
                if let Some(expr) = actor.token_constraint.as_deref() {
                    if !eval_policy_condition(expr, &ctx).unwrap_or(false) {
                        return Decision::deny("denied by token cel_constraint");
                    }
                }
                if let Ok(ev) =
                    self.evaluate_grants_for_resource(actor, &b.path, "blobs", verb, &ctx)
                {
                    if let Some(reason) = ev.deny_reason {
                        return Decision::deny(reason);
                    }
                    let owner_ok = baseline_owner_visible(who, actor, &b.owner);
                    if !owner_ok {
                        if let Some(gd) = grant_eval_to_decision(&ev) {
                            return base.combine(gd);
                        }
                        return Decision::deny("blob owner is not visible to caller");
                    }
                    if let Some(reason) = ev.require_proposal_reason {
                        return base.combine(Decision::require_proposal(reason));
                    }
                    return base;
                }
            }
            if !who.can_see_owner(&b.owner) {
                return Decision::deny("blob owner is not visible to caller");
            }
        }
        if let Some(o) = owner {
            if let Some(actor) = actor_opt {
                let o_json = serde_json::json!({ "owner": o });
                let ctx = PolicyEvalContext::simple(actor, None, Some(&o_json), &[]);
                if let Some(expr) = actor.token_constraint.as_deref() {
                    if !eval_policy_condition(expr, &ctx).unwrap_or(false) {
                        return Decision::deny("denied by token cel_constraint");
                    }
                }
                if let Ok(ev) =
                    self.evaluate_grants_for_resource(actor, "blobs", "blobs", verb, &ctx)
                {
                    if let Some(reason) = ev.deny_reason {
                        return Decision::deny(reason);
                    }
                    if !baseline_owner_visible(who, actor, o) {
                        if let Some(gd) = grant_eval_to_decision(&ev) {
                            return base.combine(gd);
                        }
                        return Decision::deny("blob owner is not visible to caller");
                    }
                    if let Some(reason) = ev.require_proposal_reason {
                        return base.combine(Decision::require_proposal(reason));
                    }
                } else if !baseline_owner_visible(who, actor, o) {
                    return Decision::deny("blob owner is not visible to caller");
                }
            } else if !who.can_see_owner(o) {
                return Decision::deny("blob owner is not visible to caller");
            }
        }
        base
    }

    /// Applies field-level read redaction (collection `fields.*.read` and any field-scoped grant)
    /// to a fetched [`Resource`], returning a copy safe to serialize to `who`.
    pub fn redact_resource_for_actor(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        collection: &str,
        resource: &Resource,
    ) -> Result<Resource> {
        let compiled = self.compiled_policy(collection)?;
        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(who)?;
                &owned_actor
            }
        };
        if actor.is_superuser && !actor.is_agent {
            return Ok(resource.clone());
        }
        let has_fields = compiled.as_deref().is_some_and(|c| !c.fields.is_empty());
        let has_grants = self.has_any_grants_for_collection(collection)?;
        if !has_fields && !has_grants {
            return Ok(resource.clone());
        }

        let mut out = resource.clone();
        let conn = self.conn();
        let grant_allowed = if has_grants && !baseline_owner_visible(who, actor, &resource.owner) {
            let rec_json = resource.to_json();
            let ref_resolver = make_ref_resolver(&conn);
            let ctx = PolicyEvalContext {
                actor,
                record: Some(&rec_json),
                next: None,
                input: None,
                changed_fields: &[],
                ref_resolver: Some(&ref_resolver),
                grant_checker: None,
            };
            evaluate_grants_for_resource_conn(
                &conn,
                actor,
                &resource.path(),
                collection,
                RecordVerb::Read,
                &ctx,
            )?
            .allowed_fields
        } else {
            None
        };
        redact_resource_in_place_conn(
            &conn,
            actor,
            compiled.as_deref(),
            grant_allowed.as_ref(),
            &mut out,
        );
        Ok(out)
    }

    /// Rejects `filter_str` with `PermissionDenied` if it references a field in `collection`
    /// that `who` cannot statically read under `CollectionPolicy.fields`.
    pub fn check_filter_redaction(
        &self,
        who: &Principal,
        collection: &str,
        filter_str: &str,
    ) -> Result<()> {
        if filter_str.trim().is_empty() {
            return Ok(());
        }
        let Some(compiled) = self.compiled_policy(collection)? else {
            return Ok(());
        };
        if compiled.fields.is_empty() {
            return Ok(());
        }
        let actor = self.actor_context(who)?;
        let redacted = crate::policy::static_redacted_fields(&compiled, &actor);
        if crate::policy::filter_references_any_field(filter_str, &redacted).is_some() {
            return Err(Error::PermissionDenied(
                "cannot filter on a field restricted by read policy".into(),
            ));
        }
        Ok(())
    }

    /// Applies field-level read redaction to a serialized JSON snapshot (e.g., `/v1/changes` or `expand`).
    pub fn redact_snapshot_for_actor(
        &self,
        who: &Principal,
        collection: &str,
        snapshot: &mut Value,
    ) -> Result<Vec<String>> {
        let actor = self.actor_context(who)?;
        self.redact_snapshot_with_actor(&actor, collection, snapshot)
    }

    /// Applies field-level read redaction to a serialized JSON snapshot using a pre-built
    /// [`ActorContext`] (e.g., with `is_agent = true` on the MCP channel).
    pub fn redact_snapshot_with_actor(
        &self,
        actor: &ActorContext,
        collection: &str,
        snapshot: &mut Value,
    ) -> Result<Vec<String>> {
        if actor.is_superuser && !actor.is_agent {
            return Ok(Vec::new());
        }
        let Some(compiled) = self.compiled_policy(collection)? else {
            return Ok(Vec::new());
        };
        if compiled.fields.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let ref_resolver = make_ref_resolver(&conn);
        let snap_clone = snapshot.clone();
        let ctx = PolicyEvalContext {
            actor,
            record: Some(&snap_clone),
            next: None,
            input: None,
            changed_fields: &[],
            ref_resolver: Some(&ref_resolver),
            grant_checker: None,
        };
        Ok(redact_record_json(&compiled, snapshot, &ctx, None))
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
        self.authorize_record_with_actor(
            who,
            None,
            target_collection,
            app_scope_collection,
            record,
            verb,
        )
    }

    /// Like [`authorize_record`], using a pre-built [`ActorContext`] (e.g., MCP `as_agent_channel()`).
    pub fn authorize_record_with_actor(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
        record: &Resource,
        verb: RecordVerb,
    ) -> Result<bool> {
        Ok(self
            .evaluate_record_policy(
                who,
                actor_override,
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
        self.list_visibility_filter_with_actor(who, None, target_collection, app_scope_collection)
    }

    /// Like [`list_visibility_filter`], using a pre-built [`ActorContext`] (e.g., MCP `as_agent_channel()`).
    pub fn list_visibility_filter_with_actor(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        target_collection: &str,
        app_scope_collection: &str,
    ) -> Result<VisibilityFilter> {
        let coarse = coarse_capability_decision(who, app_scope_collection, RecordVerb::Read);
        if coarse.is_deny() {
            return Ok(VisibilityFilter::None);
        }

        let actor = match actor_override {
            Some(a) => a.clone(),
            None => self.actor_context(who)?,
        };
        let compiled = self.compiled_policy(target_collection)?;
        let has_custom_read_allow = compiled
            .as_deref()
            .is_some_and(|c| c.for_verb(RecordVerb::Read).allow.is_some());

        // Unauthenticated callers can only list a non-`users` collection with an explicit
        // `read.allow` CEL rule, and every row is checked strictly by CEL (no grants/baseline).
        if !actor.is_authenticated {
            if target_collection == "users" || !has_custom_read_allow {
                return Ok(VisibilityFilter::None);
            }
            return Ok(VisibilityFilter::FilterPolicy {
                actor: Box::new(actor),
                admin_unrestricted: false,
                pushdown_owners: None,
                grant_subjects: Vec::new(),
            });
        }

        let has_grants = self.has_any_grants_for_collection(target_collection)?;
        let has_read_deny = compiled
            .as_deref()
            .is_some_and(|c| c.for_verb(RecordVerb::Read).deny.is_some());
        let has_posture = compiled
            .as_deref()
            .is_some_and(|c| c.default_posture.is_some());
        let has_field_reads = compiled
            .as_deref()
            .is_some_and(|c| c.fields.values().any(|f| f.read.is_some()));
        let has_token_constraint = actor.token_constraint.is_some();

        // Guest with no grants and no custom read allow / authenticated_read posture sees nothing.
        if !baseline_role_allows(who, target_collection, RecordVerb::Read)
            && !has_grants
            && !has_custom_read_allow
            && !matches!(
                compiled.as_deref().and_then(|c| c.default_posture),
                Some(DefaultPosture::AuthenticatedRead)
            )
        {
            return Ok(VisibilityFilter::None);
        }

        // Fast path: no policy, no grants, no token constraint, and no custom groups beyond default owner filter!
        let has_custom_groups = actor
            .groups
            .iter()
            .any(|g| !matches!(g.as_str(), "groups/admins" | "groups/members" | "groups/household" | "groups/guests"));
        if !has_custom_read_allow
            && !has_read_deny
            && !has_posture
            && !has_field_reads
            && !has_grants
            && !has_token_constraint
            && !has_custom_groups
        {
            return Ok(VisibilityFilter::All);
        }

        let admin_unrestricted = matches!(who, Principal::Superuser { .. });
        if actor.is_superuser && !actor.is_agent {
            return Ok(VisibilityFilter::All);
        }

        // Determine SQL pushdown eligibility:
        // Safe to push down `owner IN (...) OR EXISTS(grant)` when:
        // - no custom `read.allow` CEL expression (which might traverse `record.project.owner`), AND
        // - posture is None or OwnerAndGrants (for AdminOnly/AuthenticatedRead/Custom we let row evaluator decide).
        let pushdown_owners = if !has_custom_read_allow
            && matches!(
                compiled.as_deref().and_then(|c| c.default_posture),
                None | Some(DefaultPosture::OwnerAndGrants)
            )
        {
            if compiled
                .as_deref()
                .and_then(|c| c.default_posture)
                == Some(DefaultPosture::OwnerAndGrants)
            {
                // Under explicit `owner_and_grants`, even admins only match their own / group owners + grants.
                let mut owners = Vec::with_capacity(actor.groups.len() + 2);
                owners.push(actor.principal.clone());
                for g in &actor.groups {
                    owners.push(g.clone());
                    if g == "groups/household" {
                        owners.push("household".into());
                    }
                }
                Some(owners)
            } else {
                pushdown_owner_list(who, &actor)
            }
        } else {
            None
        };

        let grant_subjects = grant_subject_list(&actor);
        Ok(VisibilityFilter::FilterPolicy {
            actor: Box::new(actor),
            admin_unrestricted,
            pushdown_owners,
            grant_subjects,
        })
    }

    /// Checks whether `who` can read a change-feed snapshot in `target_collection`.
    pub fn can_read_snapshot(
        &self,
        who: &Principal,
        target_collection: &str,
        app_scope_collection: &str,
        snapshot: &Value,
    ) -> Result<bool> {
        let actor = self.actor_context(who)?;
        self.can_read_snapshot_with_actor(
            who,
            &actor,
            target_collection,
            app_scope_collection,
            snapshot,
        )
    }

    /// Checks whether `who` (evaluated with `actor`, e.g. `as_agent_channel()`) can read a
    /// change-feed snapshot in `target_collection`.
    pub fn can_read_snapshot_with_actor(
        &self,
        who: &Principal,
        actor: &ActorContext,
        target_collection: &str,
        app_scope_collection: &str,
        snapshot: &Value,
    ) -> Result<bool> {
        if actor.is_superuser && !actor.is_agent {
            return Ok(true);
        }
        let coarse = coarse_capability_decision(who, app_scope_collection, RecordVerb::Read);
        if coarse.is_deny() {
            return Ok(false);
        }
        let owner = snapshot
            .get("owner")
            .and_then(Value::as_str)
            .unwrap_or("household");
        let id = snapshot
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = snapshot
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("{target_collection}/{id}"));

        let compiled = self.compiled_policy(target_collection)?;
        let conn = self.conn();
        let ref_resolver = make_ref_resolver(&conn);
        let base_ctx = PolicyEvalContext {
            actor,
            record: Some(snapshot),
            next: None,
            input: None,
            changed_fields: &[],
            ref_resolver: Some(&ref_resolver),
            grant_checker: None,
        };

        if !actor.is_authenticated {
            if target_collection == "users" {
                return Ok(false);
            }
            let Some(comp) = compiled.as_deref() else {
                return Ok(false);
            };
            if comp.for_verb(RecordVerb::Read).allow.is_none() {
                return Ok(false);
            }
            let d = evaluate_compiled_verb_policy(comp, RecordVerb::Read, &base_ctx, None);
            return Ok(d.is_allow());
        }

        if let Some(expr) = actor.token_constraint.as_deref() {
            if !eval_policy_condition(expr, &base_ctx)? {
                return Ok(false);
            }
        }

        let grant_eval = evaluate_grants_for_resource_conn(
            &conn,
            actor,
            &path,
            target_collection,
            RecordVerb::Read,
            &base_ctx,
        )?;
        if grant_eval.deny_reason.is_some() {
            return Ok(false);
        }
        let has_grant_read =
            grant_eval.allow_grant_id.is_some() || grant_eval.require_proposal_reason.is_some();

        let grant_checker = |res_path: &str, verb_s: &str| -> bool {
            let Ok(v) = RecordVerb::parse(verb_s) else {
                return false;
            };
            let c = collection_key_for_grant_path(res_path);
            has_allow_grant_for_conn(&conn, actor, res_path, &c, v, &base_ctx)
        };
        let full_ctx = PolicyEvalContext {
            actor,
            record: Some(snapshot),
            next: None,
            input: None,
            changed_fields: &[],
            ref_resolver: Some(&ref_resolver),
            grant_checker: Some(&grant_checker),
        };

        let has_explicit_row_gate = compiled.as_deref().is_some_and(|c| {
            c.default_posture.is_some() || c.for_verb(RecordVerb::Read).allow.is_some()
        });
        if let Some(comp) = compiled.as_deref() {
            let d = evaluate_compiled_verb_policy(comp, RecordVerb::Read, &full_ctx, None);
            if !d.is_allow() {
                return Ok(false);
            }
        }
        if !has_explicit_row_gate {
            let baseline_ok = baseline_role_allows(who, target_collection, RecordVerb::Read)
                && baseline_owner_visible(who, actor, owner);
            if !baseline_ok && !has_grant_read {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// True if `who` is allowed to read or delete `blob` directly.
    pub fn authorize_blob(&self, who: &Principal, blob: &Blob, access: Access) -> Result<bool> {
        self.authorize_blob_with_actor(who, None, blob, access)
    }

    /// Like [`authorize_blob`], using a pre-built [`ActorContext`] (e.g., MCP `as_agent_channel()`).
    pub fn authorize_blob_with_actor(
        &self,
        who: &Principal,
        actor_override: Option<&ActorContext>,
        blob: &Blob,
        access: Access,
    ) -> Result<bool> {
        Ok(self
            .evaluate_blob_policy_with_actor(who, actor_override, Some(blob), None, access)
            .is_allow())
    }

    /// True if `who` is allowed to upload a new blob with `owner`.
    pub fn authorize_blob_upload(&self, who: &Principal, owner: &str) -> Result<bool> {
        Ok(self
            .evaluate_blob_policy(who, None, Some(owner), Access::Write)
            .is_allow())
    }

    /// Lists blobs visible to `who` (honoring Permissions v2 groups, grants, and token constraints).
    pub fn visible_blobs(&self, who: &Principal, limit: i64) -> Result<Vec<Blob>> {
        if !principal_blob_decision(who, Access::Read).is_allow() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 1000) as usize;
        let actor = self.actor_context(who)?;
        if actor.is_superuser && !actor.is_agent {
            return self.blobs(None, limit as i64);
        }
        let candidates = self.blobs(None, (limit * 4).clamp(limit, 1000) as i64)?;
        let mut out = Vec::with_capacity(limit.min(candidates.len()));
        for b in candidates {
            if self
                .evaluate_blob_policy_with_actor(who, Some(&actor), Some(&b), None, Access::Read)
                .is_allow()
            {
                out.push(b);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Dry-run policy simulator powering `POST /v1/policies:explain`.
    pub fn explain_policy(&self, req: &ExplainPolicyInput) -> Result<PolicyExplainResult> {
        let sim_principal = self.resolve_simulated_principal(req.actor.trim())?;
        let actor = self.actor_context(&sim_principal)?;
        self.explain_policy_for_actor(
            &sim_principal,
            &actor,
            &req.verb,
            &req.resource,
            req.input.as_ref(),
        )
    }

    /// Dry-run policy simulator evaluated directly against a resolved `(Principal, ActorContext)`.
    ///
    /// Used both by admin simulation (`explain_policy`) and by non-admin / agent self-introspection
    /// so attenuated token scopes, CEL constraints, and MCP `is_agent = true` flags are preserved.
    pub fn explain_policy_for_actor(
        &self,
        sim_principal: &Principal,
        actor: &ActorContext,
        verb_raw: &str,
        resource_raw: &str,
        input: Option<&Value>,
    ) -> Result<PolicyExplainResult> {
        let verb = RecordVerb::parse(verb_raw)?;
        let resource_trimmed = resource_raw.trim();
        if resource_trimmed.is_empty() {
            return Err(Error::invalid("resource must be a collection or resource path"));
        }

        let mut trace: Vec<PolicyExplainStep> = Vec::new();
        let mut redacted_fields: Vec<String> = Vec::new();

        let (collection, decision) = if verb == RecordVerb::Create {
            let (coll_key, parent_path) = if self.collection(resource_trimmed).is_ok() {
                (resource_trimmed.to_string(), String::new())
            } else if let Ok(pc) = crate::paths::parse_collection_path(resource_trimmed, false) {
                self.collection(&pc.collection)?;
                (pc.collection, pc.parent)
            } else {
                return Err(Error::NotFound(format!(
                    "no collection named \"{resource_trimmed}\""
                )));
            };
            let input_val = input.cloned().unwrap_or_else(|| serde_json::json!({}));
            let default_owner = if !parent_path.is_empty() {
                self.get_by_path(&parent_path)
                    .map(|p| p.owner)
                    .unwrap_or_else(|_| "household".into())
            } else {
                "household".into()
            };
            let owner = input_val
                .get("owner")
                .and_then(Value::as_str)
                .unwrap_or(&default_owner);
            let dec = self.evaluate_create_policy_internal(
                sim_principal,
                Some(actor),
                &coll_key,
                &coll_key,
                &parent_path,
                owner,
                &input_val,
                Some(&mut trace),
            )?;
            (coll_key, dec)
        } else {
            let parsed = crate::paths::parse_resource_path(resource_trimmed).map_err(|_| {
                Error::invalid(format!(
                    "verb \"{}\" requires a record path like {{collection}}/<id>",
                    verb_word(verb)
                ))
            })?;
            let coll_key = parsed.collection.clone();
            self.collection(&coll_key)?;
            let record = self.get_by_path(&parsed.full_path())?;
            let (dec, restricted_fields) = self.evaluate_record_policy_internal(
                sim_principal,
                Some(actor),
                &coll_key,
                &coll_key,
                &record,
                verb,
                input,
                Some(&mut trace),
            )?;
            if verb == RecordVerb::Read && !dec.is_deny() {
                if let Some(allowed) = &restricted_fields {
                    for k in record.data.keys() {
                        if !allowed.contains(k) {
                            redacted_fields.push(k.clone());
                        }
                    }
                }
                if let Some(comp) = self.compiled_policy(&coll_key)? {
                    if !comp.fields.is_empty() {
                        let conn = self.conn();
                        let ref_resolver = make_ref_resolver(&conn);
                        let rec_json = record.to_json();
                        let ctx = PolicyEvalContext {
                            actor,
                            record: Some(&rec_json),
                            next: None,
                            input: None,
                            changed_fields: &[],
                            ref_resolver: Some(&ref_resolver),
                            grant_checker: None,
                        };
                        let mut val = Value::Object(record.data.clone());
                        let mut from_policy = redact_record_json(&comp, &mut val, &ctx, None);
                        redacted_fields.append(&mut from_policy);
                    }
                }
                redacted_fields.sort();
                redacted_fields.dedup();
            }
            (coll_key, dec)
        };
        let collection = collection.as_str();

        let sql_pushdown = matches!(
            self.list_visibility_filter(sim_principal, collection, collection)?,
            VisibilityFilter::All
                | VisibilityFilter::FilterPolicy {
                    pushdown_owners: Some(_),
                    ..
                }
        );

        Ok(PolicyExplainResult {
            decision,
            sql_pushdown,
            redacted_fields,
            trace,
        })
    }

    fn resolve_simulated_principal(&self, actor_path: &str) -> Result<Principal> {
        if actor_path == "anonymous" {
            return Ok(Principal::Anonymous);
        }
        if let Some(su_id) = actor_path.strip_prefix("superusers/") {
            let su = self.get_superuser(su_id)?;
            return Ok(Principal::Superuser {
                id: su.id,
                email: su.email,
            });
        }
        if let Some(uid) = actor_path.strip_prefix("users/") {
            let conn = self.conn();
            let email = crate::auth_v2::active_user_email_conn(&conn, uid)?
                .ok_or_else(|| Error::NotFound(format!("{actor_path} not found")))?;
            return Ok(Principal::User {
                id: uid.to_string(),
                email,
            });
        }
        if let Some(rest) = actor_path.strip_prefix("apps/") {
            let (app_id, acting_path) = match rest.split_once('@') {
                Some((a, p)) => (a, Some(p)),
                None => (rest, None),
            };
            let app = self.app(app_id)?;
            let user = match acting_path {
                Some(acct) => {
                    let conn = self.conn();
                    if let Some(su_id) = acct.strip_prefix("superusers/") {
                        if crate::auth_v2::superuser_email_conn(&conn, su_id)?.is_none() {
                            return Err(Error::NotFound(format!("{acct} not found")));
                        }
                        Some(crate::auth::ActingUser {
                            path: acct.to_string(),
                            is_superuser: true,
                        })
                    } else if let Some(uid) = acct.strip_prefix("users/") {
                        if crate::auth_v2::active_user_email_conn(&conn, uid)?.is_none() {
                            return Err(Error::NotFound(format!("{acct} not found")));
                        }
                        Some(crate::auth::ActingUser {
                            path: acct.to_string(),
                            is_superuser: false,
                        })
                    } else {
                        return Err(Error::invalid(format!(
                            "delegated actor \"{acct}\" must be users/<id> or superusers/<id>"
                        )));
                    }
                }
                None => None,
            };
            let granted: Vec<String> = {
                let conn = self.conn();
                let mut stmt =
                    conn.prepare("SELECT person FROM app_grants WHERE app_id = ?1 ORDER BY person")?;
                let rows = stmt
                    .query_map(params![app_id], |r| r.get(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            };
            return Ok(Principal::App {
                id: app.id,
                scopes: app.scopes,
                extensions: app.extensions,
                user,
                granted,
                cel_constraint: None,
            });
        }
        Err(Error::invalid(format!(
            "actor \"{actor_path}\" must be superusers/<id>, users/<id>, apps/<id>, or apps/<id>@users/<id>"
        )))
    }
}

fn decision_label(d: &Decision) -> &'static str {
    match d {
        Decision::Allow => "allow",
        Decision::RequireProposal { .. } => "require_proposal",
        Decision::Deny { .. } => "deny",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_and_app_scope_matrix() {
        let store = Store::open_in_memory().unwrap();
        let admin = Principal::Superuser {
            id: "alex".into(),
            email: "alex@example.com".into(),
        };
        let member = Principal::User {
            id: "sam".into(),
            email: None,
        };
        let app_for_member = Principal::App {
            id: "grocery-list".into(),
            scopes: vec!["grocery_items:write".into(), "blobs:read".into()],
            extensions: vec![],
            user: Some(crate::auth::ActingUser {
                path: "users/sam".into(),
                is_superuser: false,
            }),
            granted: vec![],
            cel_constraint: None,
        };

        assert!(store
            .authorize_create(&admin, "users", "users", "household")
            .unwrap());
        assert!(!store
            .authorize_create(&member, "users", "users", "household")
            .unwrap());
        assert!(store
            .authorize_create(&member, "grocery_items", "grocery_items", "household")
            .unwrap());
        assert!(store
            .authorize_create(&member, "grocery_items", "grocery_items", "users/sam")
            .unwrap());
        assert!(!store
            .authorize_create(&member, "grocery_items", "grocery_items", "superusers/alex")
            .unwrap());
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

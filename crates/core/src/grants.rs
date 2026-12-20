//! Explicit per-record, per-collection, and per-blob resource grants (`grants/{id}`).
//!
//! Grants provide Appwrite/Zanzibar-style sharing and targeted overrides with
//! tri-state effects (`allow`, `require_proposal`, `deny`), optional field masks,
//! optional CEL `condition` guards, and optional automatic `expire_time`.

use std::collections::HashSet;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::access::RecordVerb;
use crate::policy::{eval_policy_condition, validate_policy_expr, ActorContext, Decision, PolicyEvalContext};
use crate::schema::owners_match;
use crate::store::Store;
use crate::{ids, timefmt, Error, Principal, Result};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS grants (
    id          TEXT PRIMARY KEY,
    subject     TEXT NOT NULL,
    resource    TEXT NOT NULL,
    verbs       TEXT NOT NULL,
    effect      TEXT NOT NULL DEFAULT 'allow',
    fields      TEXT,
    condition   TEXT,
    granted_by  TEXT NOT NULL,
    expire_time TEXT,
    create_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS grants_by_subject  ON grants (subject, resource);
CREATE INDEX IF NOT EXISTS grants_by_resource ON grants (resource);
"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantEffect {
    #[default]
    Allow,
    RequireProposal,
    Deny,
}

impl GrantEffect {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireProposal => "require_proposal",
            Self::Deny => "deny",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "allow" => Ok(Self::Allow),
            "require_proposal" => Ok(Self::RequireProposal),
            "deny" => Ok(Self::Deny),
            other => Err(Error::invalid(format!(
                "grant effect must be \"allow\", \"require_proposal\", or \"deny\" (got \"{other}\")"
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Grant {
    pub path: String,
    pub id: String,
    pub subject: String,
    pub resource: String,
    pub verbs: Vec<String>,
    pub effect: GrantEffect,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    pub granted_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
    pub create_time: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateGrantInput {
    pub subject: String,
    pub resource: String,
    pub verbs: Vec<String>,
    #[serde(default)]
    pub effect: GrantEffect,
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub expire_time: Option<String>,
}

/// Summary of matching grants for a single `(actor, resource, verb)` check.
#[derive(Debug, Clone, Default)]
pub struct GrantEvalResult {
    pub deny_reason: Option<String>,
    pub allow_grant_id: Option<String>,
    pub require_proposal_reason: Option<String>,
    /// When `Some`, matching allow grant(s) restrict visible/writable fields to this set.
    /// `None` means unrestricted fields.
    pub allowed_fields: Option<HashSet<String>>,
}

pub fn validate_grant_subject(raw: &str) -> Result<String> {
    let s = raw.trim();
    if s == "*" {
        return Ok("*".into());
    }
    let Some((prefix, id)) = s.split_once('/') else {
        return Err(Error::invalid(format!(
            "grant subject \"{raw}\" must be users/{{id}}, people/{{id}}, groups/{{id}}, apps/{{id}}, or \"*\""
        )));
    };
    if !matches!(prefix, "users" | "people" | "groups" | "apps") {
        return Err(Error::invalid(format!(
            "grant subject \"{raw}\" must start with users/, people/, groups/, apps/, or be \"*\""
        )));
    }
    ids::validate(id)?;
    Ok(format!("{prefix}/{id}"))
}

pub fn validate_grant_resource(raw: &str) -> Result<String> {
    let s = raw.trim();
    if s == "*" {
        return Ok("*".into());
    }
    if let Some((coll, id)) = s.split_once('/') {
        if coll.is_empty() || id.is_empty() || id.contains('/') {
            return Err(Error::invalid(format!(
                "grant resource \"{raw}\" is not a valid resource path"
            )));
        }
        crate::filter::check_path(coll)?;
        ids::validate(id)?;
        return Ok(format!("{coll}/{id}"));
    }
    crate::filter::check_path(s)?;
    Ok(s.to_string())
}

fn validate_grant_verbs(verbs: &[String]) -> Result<Vec<String>> {
    if verbs.is_empty() {
        return Err(Error::invalid("grant verbs must not be empty"));
    }
    let mut out = Vec::with_capacity(verbs.len());
    for v in verbs {
        let norm = v.trim().to_ascii_lowercase();
        if !matches!(
            norm.as_str(),
            "read" | "create" | "update" | "delete" | "extend" | "*"
        ) {
            return Err(Error::invalid(format!(
                "invalid grant verb \"{v}\" (expected read, create, update, delete, extend, or *)"
            )));
        }
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}

fn verb_matches(grant_verbs: &[String], verb: RecordVerb) -> bool {
    let target = match verb {
        RecordVerb::Read => "read",
        RecordVerb::Create => "create",
        RecordVerb::Update => "update",
        RecordVerb::Extend => "extend",
        RecordVerb::Delete => "delete",
    };
    grant_verbs.iter().any(|v| {
        v == "*"
            || v == target
            || (verb == RecordVerb::Extend && v == "update")
    })
}

fn row_to_grant(r: &rusqlite::Row<'_>) -> rusqlite::Result<Grant> {
    let id: String = r.get(0)?;
    let verbs_s: String = r.get(3)?;
    let effect_s: String = r.get(4)?;
    let fields_s: Option<String> = r.get(5)?;
    Ok(Grant {
        path: format!("grants/{id}"),
        id,
        subject: r.get(1)?,
        resource: r.get(2)?,
        verbs: serde_json::from_str(&verbs_s).unwrap_or_default(),
        effect: GrantEffect::parse(&effect_s).unwrap_or(GrantEffect::Allow),
        fields: fields_s.and_then(|s| serde_json::from_str(&s).ok()),
        condition: r.get(6)?,
        granted_by: r.get(7)?,
        expire_time: r.get(8)?,
        create_time: r.get(9)?,
    })
}

pub(crate) fn delete_grants_for_resource_conn(conn: &Connection, resource: &str) -> Result<()> {
    conn.execute("DELETE FROM grants WHERE resource = ?1", params![resource])?;
    Ok(())
}

pub(crate) fn delete_grants_for_collection_conn(conn: &Connection, collection: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM grants WHERE resource = ?1 OR substr(resource, 1, length(?1) + 1) = ?1 || '/'",
        params![collection],
    )?;
    Ok(())
}

fn actor_principal_subjects(actor: &ActorContext) -> Vec<String> {
    let mut subs = Vec::with_capacity(actor.groups.len() + 2);
    subs.push(actor.principal.clone());
    subs.extend(actor.groups.iter().cloned());
    subs.push("*".to_string());
    subs
}

fn actor_client_subjects(actor: &ActorContext) -> Vec<String> {
    let mut subs = Vec::new();
    if let Some(c) = &actor.client {
        if c != &actor.principal {
            subs.push(c.clone());
            subs.extend(actor.client_groups.iter().cloned());
        }
    }
    subs
}

impl Store {
    /// Creates a new resource grant with strict anti-escalation enforcement.
    pub fn create_grant(
        &self,
        who: &Principal,
        actor: &ActorContext,
        input: CreateGrantInput,
    ) -> Result<Grant> {
        if matches!(who, Principal::Share { .. }) {
            return Err(Error::PermissionDenied(
                "shared pages cannot create grants".into(),
            ));
        }
        let subject = validate_grant_subject(&input.subject)?;
        let resource = validate_grant_resource(&input.resource)?;
        let verbs = validate_grant_verbs(&input.verbs)?;
        let fields = match input.fields {
            Some(fs) if !fs.is_empty() => {
                for f in &fs {
                    crate::filter::check_path(f)?;
                }
                Some(fs)
            }
            _ => None,
        };
        let condition = match input.condition.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(expr) => {
                validate_policy_expr(expr, RecordVerb::Update)?;
                Some(expr.to_string())
            }
            None => None,
        };
        let expire_time = match input.expire_time.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => Some(timefmt::normalize(raw)?),
            None => None,
        };

        // Apps/agents require explicit `grants:manage` scope.
        if let Principal::App { scopes, .. } = who {
            if !scopes.iter().any(|s| s == "grants:manage" || s == "*:write") {
                return Err(Error::PermissionDenied(format!(
                    "{} needs grants:manage scope to create grants",
                    who.path()
                )));
            }
        }

        // Authority check: Admin OR resource owner (for record/blob resources).
        let is_admin = actor.is_admin_group();
        if !is_admin {
            if resource == "*" || !resource.contains('/') {
                return Err(Error::PermissionDenied(
                    "only admins can create collection-wide or wildcard grants".into(),
                ));
            }
            if let Some(blob_id) = resource.strip_prefix("blobs/") {
                let blob = self.blob(blob_id)?;
                if !owners_match(&blob.owner, &actor.principal, &actor.groups) {
                    return Err(Error::PermissionDenied(format!(
                        "{} does not own {resource}",
                        actor.principal
                    )));
                }
            } else if let Some((coll, id)) = resource.split_once('/') {
                let rec = self.get(coll, id)?;
                if !owners_match(&rec.owner, &actor.principal, &actor.groups) {
                    return Err(Error::PermissionDenied(format!(
                        "{} does not own {resource}",
                        actor.principal
                    )));
                }
            }
        }

        // Anti-escalation for apps/agents creating `allow` grants: cannot grant verbs they don't hold.
        if matches!(who, Principal::App { .. }) && input.effect == GrantEffect::Allow {
            if resource == "*" {
                return Err(Error::PermissionDenied(
                    "apps/agents cannot create wildcard allow grants".into(),
                ));
            }
            if let Some(blob_id) = resource.strip_prefix("blobs/") {
                let blob = self.blob(blob_id)?;
                for v in &verbs {
                    let acc = if v == "read" {
                        crate::Access::Read
                    } else {
                        crate::Access::Write
                    };
                    if !self
                        .evaluate_blob_policy(who, Some(&blob), Some(&blob.owner), acc)
                        .is_allow()
                    {
                        return Err(Error::PermissionDenied(format!(
                            "{} cannot grant \"{v}\" on {resource} without direct permission",
                            who.path()
                        )));
                    }
                }
            } else {
                let coll = resource.split_once('/').map(|(c, _)| c).unwrap_or(&resource);
                for v in &verbs {
                    let check_verbs: &[RecordVerb] = match v.as_str() {
                        "read" => &[RecordVerb::Read],
                        "create" => &[RecordVerb::Create],
                        "update" => &[RecordVerb::Update],
                        "extend" => &[RecordVerb::Extend],
                        "delete" => &[RecordVerb::Delete],
                        "*" => &[
                            RecordVerb::Read,
                            RecordVerb::Create,
                            RecordVerb::Update,
                            RecordVerb::Delete,
                        ],
                        _ => &[],
                    };
                    for &rv in check_verbs {
                        let d = crate::policy::scope_decision_for_record(&actor.scopes, coll, rv);
                        if !d.is_allow() {
                            return Err(Error::PermissionDenied(format!(
                                "{} cannot grant \"{v}\" on {resource} (insufficient scope)",
                                who.path()
                            )));
                        }
                    }
                }
            }
        }

        let id = ids::generate("gr");
        let now = timefmt::now();
        let verbs_json = serde_json::to_string(&verbs)
            .map_err(|e| Error::Internal(format!("can't serialize grant verbs: {e}")))?;
        let fields_json = fields
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize grant fields: {e}")))?;

        self.conn().execute(
            "INSERT INTO grants (id, subject, resource, verbs, effect, fields, condition, granted_by, expire_time, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                id,
                subject,
                resource,
                verbs_json,
                input.effect.as_str(),
                fields_json,
                condition,
                actor.path,
                expire_time,
                now
            ],
        )?;

        Ok(Grant {
            path: format!("grants/{id}"),
            id,
            subject,
            resource,
            verbs,
            effect: input.effect,
            fields,
            condition,
            granted_by: actor.path.clone(),
            expire_time,
            create_time: now,
        })
    }

    /// Lists non-expired grants visible to `actor`, optionally filtered by subject/resource/effect.
    pub fn list_grants(
        &self,
        who: &Principal,
        actor: &ActorContext,
        subject: Option<&str>,
        resource: Option<&str>,
        effect: Option<&str>,
    ) -> Result<Vec<Grant>> {
        if matches!(who, Principal::Share { .. }) {
            return Err(Error::PermissionDenied(
                "shared pages cannot list grants".into(),
            ));
        }
        let now = timefmt::now();
        let mut sql = String::from(
            "SELECT id, subject, resource, verbs, effect, fields, condition, granted_by, expire_time, create_time
             FROM grants WHERE (expire_time IS NULL OR expire_time > ?)",
        );
        let mut vals: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Text(now)];
        if let Some(sub) = subject.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND subject = ?");
            vals.push(rusqlite::types::Value::Text(sub.to_string()));
        }
        if let Some(res) = resource.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND resource = ?");
            vals.push(rusqlite::types::Value::Text(res.to_string()));
        }
        if let Some(eff) = effect.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND effect = ?");
            vals.push(rusqlite::types::Value::Text(eff.to_ascii_lowercase()));
        }
        sql.push_str(" ORDER BY create_time DESC, id DESC LIMIT 500");

        let rows: Vec<Grant> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(&sql)?;
            let mapped = stmt
                .query_map(rusqlite::params_from_iter(vals), row_to_grant)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            mapped
        };

        if actor.is_admin_group() {
            return Ok(rows);
        }
        let my_subjects = actor_principal_subjects(actor);
        let mut out = Vec::new();
        for g in rows {
            if g.granted_by == actor.path || my_subjects.contains(&g.subject) {
                out.push(g);
                continue;
            }
            if let Some((coll, id)) = g.resource.split_once('/') {
                if coll == "blobs" {
                    if let Ok(b) = self.blob(id) {
                        if owners_match(&b.owner, &actor.principal, &actor.groups) {
                            out.push(g);
                        }
                    }
                } else if let Ok(r) = self.get(coll, id) {
                    if owners_match(&r.owner, &actor.principal, &actor.groups) {
                        out.push(g);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Revokes a grant by ID (or `grants/{id}`).
    pub fn delete_grant(
        &self,
        who: &Principal,
        actor: &ActorContext,
        raw_id: &str,
    ) -> Result<()> {
        if matches!(who, Principal::Share { .. }) {
            return Err(Error::PermissionDenied(
                "shared pages cannot revoke grants".into(),
            ));
        }
        let id = raw_id.strip_prefix("grants/").unwrap_or(raw_id);
        let grant: Grant = self
            .conn()
            .query_row(
                "SELECT id, subject, resource, verbs, effect, fields, condition, granted_by, expire_time, create_time
                 FROM grants WHERE id = ?1",
                params![id],
                row_to_grant,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("grants/{id} not found")))?;

        if let Principal::App { scopes, .. } = who {
            if !scopes.iter().any(|s| s == "grants:manage" || s == "*:write") {
                return Err(Error::PermissionDenied(format!(
                    "{} needs grants:manage scope to revoke grants",
                    who.path()
                )));
            }
        }

        let mut allowed = actor.is_admin_group() || grant.granted_by == actor.path;
        if !allowed {
            if let Some(blob_id) = grant.resource.strip_prefix("blobs/") {
                if let Ok(b) = self.blob(blob_id) {
                    allowed = owners_match(&b.owner, &actor.principal, &actor.groups);
                }
            } else if let Some((coll, rec_id)) = grant.resource.split_once('/') {
                if let Ok(r) = self.get(coll, rec_id) {
                    allowed = owners_match(&r.owner, &actor.principal, &actor.groups);
                }
            }
        }
        if !allowed {
            return Err(Error::PermissionDenied(format!(
                "{} cannot revoke grants/{id}",
                actor.path
            )));
        }
        self.conn()
            .execute("DELETE FROM grants WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Evaluates all non-expired grants matching `actor` on `resource_path` (or `collection` or `*`).
    pub fn evaluate_grants_for_resource(
        &self,
        actor: &ActorContext,
        resource_path: &str,
        collection: &str,
        verb: RecordVerb,
        ctx: &PolicyEvalContext<'_>,
    ) -> Result<GrantEvalResult> {
        let conn = self.conn();
        evaluate_grants_for_resource_conn(&conn, actor, resource_path, collection, verb, ctx)
    }

    /// Quick check for CEL `has_grant(actor, record, verb)` helper.
    pub fn has_allow_grant_for(
        &self,
        actor: &ActorContext,
        resource_path: &str,
        collection: &str,
        verb: RecordVerb,
        ctx: &PolicyEvalContext<'_>,
    ) -> bool {
        let conn = self.conn();
        has_allow_grant_for_conn(&conn, actor, resource_path, collection, verb, ctx)
    }

    /// Returns true if ANY active grant exists on `collection`, records in `collection`, or `*`.
    /// Used by `Store::list` to decide whether SQL pushdown can skip grant subqueries altogether.
    pub(crate) fn has_any_grants_for_collection(&self, collection: &str) -> Result<bool> {
        has_any_grants_for_collection_conn(&self.conn(), collection)
    }
}

/// Evaluates all non-expired grants matching `actor` on `resource_path` using an open connection.
pub(crate) fn evaluate_grants_for_resource_conn(
    conn: &Connection,
    actor: &ActorContext,
    resource_path: &str,
    collection: &str,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
) -> Result<GrantEvalResult> {
    let principal_subs = actor_principal_subjects(actor);
    let client_subs = actor_client_subjects(actor);
    let now = timefmt::now();

    let grants: Vec<Grant> = {
        let mut stmt = conn.prepare(
            "SELECT id, subject, resource, verbs, effect, fields, condition, granted_by, expire_time, create_time
             FROM grants
             WHERE resource IN (?1, ?2, '*')
               AND (expire_time IS NULL OR expire_time > ?3)",
        )?;
        let rows = stmt
            .query_map(params![resource_path, collection, now], row_to_grant)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };

    let mut res = GrantEvalResult::default();
    let mut unrestricted_allow = false;
    let mut union_fields: HashSet<String> = HashSet::new();

    for g in grants {
        if !verb_matches(&g.verbs, verb) {
            continue;
        }
        let matches_principal = principal_subs.iter().any(|s| s == &g.subject);
        let matches_client = client_subs.iter().any(|s| s == &g.subject);
        if !matches_principal && !matches_client {
            continue;
        }
        // Delegated user cannot inherit `allow` grants targeting only the client app/agent;
        // client-targeted `deny` and `require_proposal` grants DO restrict the delegated call!
        if !matches_principal && g.effect == GrantEffect::Allow {
            continue;
        }
        if let Some(cond) = g.condition.as_deref() {
            if !eval_policy_condition(cond, ctx)? {
                continue;
            }
        }
        match g.effect {
            GrantEffect::Deny => {
                res.deny_reason = Some(format!("grant {} denies {}", g.path, g.resource));
                return Ok(res);
            }
            GrantEffect::RequireProposal => {
                if res.require_proposal_reason.is_none() {
                    res.require_proposal_reason =
                        Some(format!("grant {} requires proposal on {}", g.path, g.resource));
                }
                if let Some(fs) = &g.fields {
                    for f in fs {
                        union_fields.insert(f.clone());
                    }
                } else {
                    unrestricted_allow = true;
                }
            }
            GrantEffect::Allow => {
                if res.allow_grant_id.is_none() {
                    res.allow_grant_id = Some(g.path.clone());
                }
                if let Some(fs) = &g.fields {
                    for f in fs {
                        union_fields.insert(f.clone());
                    }
                } else {
                    unrestricted_allow = true;
                }
            }
        }
    }

    if !unrestricted_allow && !union_fields.is_empty() {
        res.allowed_fields = Some(union_fields);
    }
    Ok(res)
}

/// Quick connection-level check for CEL `has_grant(actor, record, verb)` helper.
pub(crate) fn has_allow_grant_for_conn(
    conn: &Connection,
    actor: &ActorContext,
    resource_path: &str,
    collection: &str,
    verb: RecordVerb,
    ctx: &PolicyEvalContext<'_>,
) -> bool {
    evaluate_grants_for_resource_conn(conn, actor, resource_path, collection, verb, ctx)
        .map(|r| {
            r.deny_reason.is_none()
                && (r.allow_grant_id.is_some() || r.require_proposal_reason.is_some())
        })
        .unwrap_or(false)
}

/// Connection-level check for whether any active grant exists on `collection`, its records, or `*`.
pub(crate) fn has_any_grants_for_collection_conn(
    conn: &Connection,
    collection: &str,
) -> Result<bool> {
    let now = timefmt::now();
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM grants
             WHERE (resource = '*' OR resource = ?1 OR substr(resource, 1, length(?1) + 1) = ?1 || '/')
               AND (expire_time IS NULL OR expire_time > ?2)
             LIMIT 1",
            params![collection, now],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Converts a grant evaluation into a tri-state [`Decision`] when access comes from grants.
pub fn grant_eval_to_decision(ev: &GrantEvalResult) -> Option<Decision> {
    if let Some(reason) = &ev.deny_reason {
        return Some(Decision::deny(reason.clone()));
    }
    if let Some(reason) = &ev.require_proposal_reason {
        return Some(Decision::require_proposal(reason.clone()));
    }
    if ev.allow_grant_id.is_some() {
        return Some(Decision::Allow);
    }
    None
}

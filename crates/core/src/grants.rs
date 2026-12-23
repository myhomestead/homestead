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
            "grant subject \"{raw}\" must be users/{{id}}, superusers/{{id}}, groups/{{id}}, apps/{{id}}, or \"*\""
        )));
    };
    if !matches!(prefix, "users" | "superusers" | "groups" | "apps") {
        return Err(Error::invalid(format!(
            "grant subject \"{raw}\" must start with users/, superusers/, groups/, apps/, or be \"*\""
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
    if let Some(blob_id) = s.strip_prefix("blobs/") {
        ids::validate(blob_id)?;
        return Ok(format!("blobs/{blob_id}"));
    }
    if s == "blobs" || s == "users" {
        return Ok(s.to_string());
    }
    // Accept:
    // - Top-level or parent-qualified collection keys (`projects`, `projects/tasks`, `work-items`)
    // - Top-level or nested resource paths (`projects/p1`, `projects/p1/tasks/t1`)
    // - Parent-scoped subcollection paths (`projects/p1/tasks`, `projects/p1/milestones/m1/tasks`)
    if crate::schema::validate_collection_key(s).is_ok() {
        return Ok(s.to_string());
    }
    if let Ok(parsed) = crate::paths::parse_resource_path(s) {
        return Ok(parsed.full_path());
    }
    if let Ok(parsed_coll) = crate::paths::parse_collection_path(s, false) {
        return Ok(format!("{}/{}", parsed_coll.parent, parsed_coll.segment));
    }
    Err(Error::invalid(format!(
        "grant resource \"{raw}\" is not a valid collection key or resource path"
    )))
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
        "DELETE FROM grants
         WHERE resource = ?1
            OR resource IN (SELECT path FROM records WHERE collection = ?1)
            OR substr(resource, 1, length(?1) + 1) = ?1 || '/'",
        params![collection],
    )?;
    if let Some((_parent_key, leaf_seg)) = collection.rsplit_once('/') {
        // Also remove any parent-scoped subcollection grants like `projects/p1/tasks`.
        let suffix = format!("/{leaf_seg}");
        let mut stmt = conn.prepare("SELECT id, resource FROM grants WHERE resource LIKE ?1")?;
        let like_pat = format!("%{suffix}");
        let ids_to_del: Vec<String> = stmt
            .query_map(params![like_pat], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .filter_map(|r| r.ok())
            .filter(|(_, res)| {
                crate::paths::parse_collection_path(res, false)
                    .is_ok_and(|p| p.collection == collection)
            })
            .map(|(id, _)| id)
            .collect();
        drop(stmt);
        for gid in ids_to_del {
            conn.execute("DELETE FROM grants WHERE id = ?1", params![gid])?;
        }
    }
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

        let is_registered_collection =
            resource != "*" && resource != "blobs" && self.collection(&resource).is_ok();

        // Authority check: Admin OR resource owner (for record, scoped subcollection, or blob resources).
        let is_admin = actor.is_admin_group();
        if !is_admin {
            if resource == "*" || resource == "blobs" || is_registered_collection || !resource.contains('/') {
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
            } else if let Ok(parsed) = crate::paths::parse_resource_path(&resource) {
                let rec = self.get_by_path(&parsed.full_path())?;
                if !owners_match(&rec.owner, &actor.principal, &actor.groups) {
                    return Err(Error::PermissionDenied(format!(
                        "{} does not own {resource}",
                        actor.principal
                    )));
                }
            } else if let Ok(parsed_coll) = crate::paths::parse_collection_path(&resource, false) {
                let parent_rec = self.get_by_path(&parsed_coll.parent)?;
                if !owners_match(&parent_rec.owner, &actor.principal, &actor.groups) {
                    return Err(Error::PermissionDenied(format!(
                        "{} does not own {}",
                        actor.principal, parsed_coll.parent
                    )));
                }
            } else {
                return Err(Error::PermissionDenied(
                    "only admins can create collection-wide or wildcard grants".into(),
                ));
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
                let coll_key = if is_registered_collection {
                    resource.clone()
                } else if let Ok(p) = crate::paths::parse_resource_path(&resource) {
                    p.collection
                } else if let Ok(p) = crate::paths::parse_collection_path(&resource, false) {
                    p.collection
                } else {
                    resource.clone()
                };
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
                        let d = crate::policy::scope_decision_for_record(&actor.scopes, &coll_key, rv);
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
        _who: &Principal,
        actor: &ActorContext,
        subject: Option<&str>,
        resource: Option<&str>,
        effect: Option<&str>,
    ) -> Result<Vec<Grant>> {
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
            } else if let Ok(parsed) = crate::paths::parse_resource_path(&grant.resource) {
                if let Ok(r) = self.get_by_path(&parsed.full_path()) {
                    allowed = owners_match(&r.owner, &actor.principal, &actor.groups);
                }
            } else if let Ok(parsed_coll) =
                crate::paths::parse_collection_path(&grant.resource, false)
            {
                if !parsed_coll.parent.is_empty() {
                    if let Ok(parent_rec) = self.get_by_path(&parsed_coll.parent) {
                        allowed = owners_match(&parent_rec.owner, &actor.principal, &actor.groups);
                    }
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

    /// Evaluates all non-expired grants matching `actor` on `resource_path`, cascading from
    /// ancestor resources/collections unless overwritten by a more specific grant.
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

    /// Returns true if ANY active grant exists on `collection`, its ancestors, records in
    /// `collection`, or `*`. Used by `Store::list` for SQL pushdown.
    pub(crate) fn has_any_grants_for_collection(&self, collection: &str) -> Result<bool> {
        has_any_grants_for_collection_conn(&self.conn(), collection)
    }
}

/// Evaluates all non-expired grants matching `actor` on `resource_path` using an open connection.
///
/// Grants cascade down the resource hierarchy (`projects/p1` -> `projects/p1/tasks` ->
/// `projects/p1/tasks/t1`) unless overwritten by a more specific tier matching the same verb.
/// Within the same specificity tier, Homestead's strict lattice (`Deny < RequireProposal < Allow`)
/// applies. Client-subject `deny` / `require_proposal` restrictions always apply across all tiers.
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

    let tiers = crate::paths::grant_specificity_tiers(resource_path, collection);
    let marks = vec!["?"; tiers.len()].join(", ");
    let sql = format!(
        "SELECT id, subject, resource, verbs, effect, fields, condition, granted_by, expire_time, create_time
         FROM grants
         WHERE resource IN ({marks})
           AND (expire_time IS NULL OR expire_time > ?)"
    );
    let mut vals: Vec<rusqlite::types::Value> = tiers
        .iter()
        .cloned()
        .map(rusqlite::types::Value::Text)
        .collect();
    vals.push(rusqlite::types::Value::Text(now));

    let grants: Vec<Grant> = {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(vals), row_to_grant)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        rows
    };

    // Filter grants by verb, subject applicability, and CEL condition once.
    let mut principal_matched: Vec<&Grant> = Vec::new();
    let mut client_require_proposal: Option<String> = None;

    for g in &grants {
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
        if matches_client && !matches_principal {
            match g.effect {
                GrantEffect::Deny => {
                    return Ok(GrantEvalResult {
                        deny_reason: Some(format!("grant {} denies {}", g.path, g.resource)),
                        ..Default::default()
                    });
                }
                GrantEffect::RequireProposal => {
                    if client_require_proposal.is_none() {
                        client_require_proposal = Some(format!(
                            "grant {} requires proposal on {}",
                            g.path, g.resource
                        ));
                    }
                }
                GrantEffect::Allow => {}
            }
        }
        if matches_principal {
            principal_matched.push(g);
        }
    }

    // Resolve principal grants tier-by-tier from most specific -> least specific.
    // The most specific tier with at least one matching grant overwrites less specific tiers.
    let mut res = GrantEvalResult::default();
    let mut unrestricted_allow = false;
    let mut union_fields: HashSet<String> = HashSet::new();

    for tier in &tiers {
        let mut tier_hit = false;
        for g in principal_matched.iter().filter(|g| g.resource == *tier) {
            tier_hit = true;
            match g.effect {
                GrantEffect::Deny => {
                    res.deny_reason = Some(format!("grant {} denies {}", g.path, g.resource));
                    return Ok(res);
                }
                GrantEffect::RequireProposal => {
                    if res.require_proposal_reason.is_none() {
                        res.require_proposal_reason = Some(format!(
                            "grant {} requires proposal on {}",
                            g.path, g.resource
                        ));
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
        if tier_hit {
            break;
        }
    }

    if res.require_proposal_reason.is_none() {
        res.require_proposal_reason = client_require_proposal;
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

/// Connection-level check for whether any active grant exists on `collection`, its ancestors,
/// its records (including cascading ancestor records), or `*`.
pub(crate) fn has_any_grants_for_collection_conn(
    conn: &Connection,
    collection: &str,
) -> Result<bool> {
    let now = timefmt::now();
    let root = collection.split('/').next().unwrap_or(collection);
    let mut keys: Vec<String> = vec!["*".to_string(), collection.to_string()];
    for anc in crate::paths::collection_key_ancestors(collection) {
        if !keys.iter().any(|k| k == anc) {
            keys.push(anc.to_string());
        }
    }
    let marks = vec!["?"; keys.len()].join(", ");
    let sql = format!(
        "SELECT 1 FROM grants
         WHERE (resource IN ({marks}) OR substr(resource, 1, length(?) + 1) = ? || '/')
           AND (expire_time IS NULL OR expire_time > ?)
         LIMIT 1"
    );
    let mut vals: Vec<rusqlite::types::Value> = keys
        .into_iter()
        .map(rusqlite::types::Value::Text)
        .collect();
    vals.push(rusqlite::types::Value::Text(root.to_string()));
    vals.push(rusqlite::types::Value::Text(root.to_string()));
    vals.push(rusqlite::types::Value::Text(now));

    let found: Option<i64> = conn
        .query_row(&sql, rusqlite::params_from_iter(vals), |r| r.get(0))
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::access::RecordVerb;
    use crate::grants::{CreateGrantInput, GrantEffect};
    use crate::paths::ParentQuery;
    use crate::policy::Decision;
    use crate::schema::{Collection, Field, Kind};
    use crate::store::{ListParams, Store};
    use crate::Principal;

    fn setup_nested_grants_store() -> (Store, Principal, Principal, Principal) {
        let store = Store::open_in_memory().unwrap();
        let admin = Principal::Superuser {
            id: "alex".into(),
            email: "alex@example.com".into(),
        };
        let sam = Principal::User {
            id: "sam".into(),
            email: None,
        };
        let bot_for_sam = Principal::App {
            id: "bot".into(),
            scopes: vec!["projects/*:write".into(), "projects:read".into()],
            extensions: vec![],
            granted: vec![],
            user: Some(crate::auth::ActingUser {
                path: "users/sam".into(),
                is_superuser: false,
            }),
            cel_constraint: None,
        };

        store
            .create("users", Some("alex"), json!({ "display_name": "Alex" }), "users/alex")
            .unwrap();
        store
            .create("users", Some("sam"), json!({ "display_name": "Sam" }), "users/sam")
            .unwrap();

        store
            .register_collections(
                &[
                    Collection {
                        name: "projects".into(),
                        parent: None,
                        type_name: "project".into(),
                        id_prefix: "pr".into(),
                        description: String::new(),
                        fields: vec![Field {
                            name: "title".into(),
                            kind: Kind::String,
                            required: true,
                            description: String::new(),
                            searchable: None,
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "tasks".into(),
                        parent: Some("projects".into()),
                        type_name: "task".into(),
                        id_prefix: "tk".into(),
                        description: String::new(),
                        fields: vec![Field {
                            name: "title".into(),
                            kind: Kind::String,
                            required: true,
                            description: String::new(),
                            searchable: None,
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "notes".into(),
                        parent: Some("projects/tasks".into()),
                        type_name: "note".into(),
                        id_prefix: "nt".into(),
                        description: String::new(),
                        fields: vec![Field {
                            name: "body".into(),
                            kind: Kind::String,
                            required: true,
                            description: String::new(),
                            searchable: None,
                        }],
                        policy: None,
                    },
                ],
                "users/alex",
            )
            .unwrap();

        (store, admin, sam, bot_for_sam)
    }

    #[test]
    fn cascading_grants_overwrite_by_specificity_and_preserve_client_ceiling() {
        let (store, admin, sam, bot_for_sam) = setup_nested_grants_store();
        let admin_actor = store.actor_context(&admin).unwrap();

        // Create Alex's private project, two tasks, and a grandchild note.
        let p1 = store
            .create(
                "projects",
                Some("p1"),
                json!({ "title": "Alex Private", "owner": "users/alex" }),
                "users/alex",
            )
            .unwrap();
        let p2 = store
            .create(
                "projects",
                Some("p2"),
                json!({ "title": "Alex Other", "owner": "users/alex" }),
                "users/alex",
            )
            .unwrap();
        let t1 = store
            .create_in_parent(
                "projects/tasks",
                &p1.path(),
                Some("t1"),
                json!({ "title": "Secret task" }),
                "users/alex",
            )
            .unwrap();
        let t2 = store
            .create_in_parent(
                "projects/tasks",
                &p1.path(),
                Some("t2"),
                json!({ "title": "Visible task" }),
                "users/alex",
            )
            .unwrap();
        let n1 = store
            .create_in_parent(
                "projects/tasks/notes",
                &t1.path(),
                Some("n1"),
                json!({ "body": "Re-allowed note" }),
                "users/alex",
            )
            .unwrap();

        // Initially Sam cannot read anything under Alex's private project.
        assert!(!store
            .evaluate_record_policy(&sam, None, "projects/tasks", "projects/tasks", &t1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());

        // 1. Ancestor record allow on projects/p1 cascades to t1, t2, n1.
        store
            .create_grant(
                &admin,
                &admin_actor,
                CreateGrantInput {
                    subject: "users/sam".into(),
                    resource: "projects/p1".into(),
                    verbs: vec!["read".into()],
                    effect: GrantEffect::Allow,
                    fields: None,
                    condition: None,
                    expire_time: None,
                },
            )
            .unwrap();
        assert!(store
            .evaluate_record_policy(&sam, None, "projects/tasks", "projects/tasks", &t1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());
        assert!(store
            .evaluate_record_policy(&sam, None, "projects/tasks", "projects/tasks", &t2, RecordVerb::Read, None)
            .unwrap()
            .is_allow());
        assert!(store
            .evaluate_record_policy(&sam, None, "projects/tasks/notes", "projects/tasks/notes", &n1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());

        // 2. More specific deny on projects/p1/tasks/t1 overwrites ancestor allow for t1 & n1, not t2.
        store
            .create_grant(
                &admin,
                &admin_actor,
                CreateGrantInput {
                    subject: "users/sam".into(),
                    resource: "projects/p1/tasks/t1".into(),
                    verbs: vec!["read".into()],
                    effect: GrantEffect::Deny,
                    fields: None,
                    condition: None,
                    expire_time: None,
                },
            )
            .unwrap();
        assert!(!store
            .evaluate_record_policy(&sam, None, "projects/tasks", "projects/tasks", &t1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());
        assert!(store
            .evaluate_record_policy(&sam, None, "projects/tasks", "projects/tasks", &t2, RecordVerb::Read, None)
            .unwrap()
            .is_allow());
        assert!(!store
            .evaluate_record_policy(&sam, None, "projects/tasks/notes", "projects/tasks/notes", &n1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());

        // Verify list SQL pushdown + row filter returns only t2.
        let vis = store
            .list_visibility_filter_with_actor(&sam, None, "projects/tasks", "projects/tasks")
            .unwrap();
        let listed = store
            .list(
                "projects/tasks",
                &ListParams {
                    parent: Some(ParentQuery::Exact("projects/p1".into())),
                    visibility: vis,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(listed.results.len(), 1);
        assert_eq!(listed.results[0].path(), "projects/p1/tasks/t2");

        // 3. Even more specific allow on projects/p1/tasks/t1/notes/n1 overwrites t1's deny!
        store
            .create_grant(
                &admin,
                &admin_actor,
                CreateGrantInput {
                    subject: "users/sam".into(),
                    resource: "projects/p1/tasks/t1/notes/n1".into(),
                    verbs: vec!["read".into()],
                    effect: GrantEffect::Allow,
                    fields: None,
                    condition: None,
                    expire_time: None,
                },
            )
            .unwrap();
        assert!(store
            .evaluate_record_policy(&sam, None, "projects/tasks/notes", "projects/tasks/notes", &n1, RecordVerb::Read, None)
            .unwrap()
            .is_allow());

        // 4. Parent-scoped subcollection grant (projects/p1/tasks) allows create under p1, not p2.
        store
            .create_grant(
                &admin,
                &admin_actor,
                CreateGrantInput {
                    subject: "users/sam".into(),
                    resource: "projects/p1/tasks".into(),
                    verbs: vec!["create".into()],
                    effect: GrantEffect::Allow,
                    fields: None,
                    condition: None,
                    expire_time: None,
                },
            )
            .unwrap();
        assert!(store
            .evaluate_create_policy_in_parent(
                &sam,
                None,
                "projects/tasks",
                "projects/tasks",
                &p1.path(),
                "users/alex",
                &json!({ "title": "New" }),
            )
            .unwrap()
            .is_allow());
        assert!(!store
            .evaluate_create_policy_in_parent(
                &sam,
                None,
                "projects/tasks",
                "projects/tasks",
                &p2.path(),
                "users/alex",
                &json!({ "title": "New" }),
            )
            .unwrap()
            .is_allow());

        // 5. Client-targeted deny on ancestor projects/p1 is NOT bypassed by child user allow on n1.
        store
            .create_grant(
                &admin,
                &admin_actor,
                CreateGrantInput {
                    subject: "apps/bot".into(),
                    resource: "projects/p1".into(),
                    verbs: vec!["read".into()],
                    effect: GrantEffect::Deny,
                    fields: None,
                    condition: None,
                    expire_time: None,
                },
            )
            .unwrap();
        let d = store
            .evaluate_record_policy(
                &bot_for_sam,
                None,
                "projects/tasks/notes",
                "projects/tasks/notes",
                &n1,
                RecordVerb::Read,
                None,
            )
            .unwrap();
        assert!(matches!(d, Decision::Deny { .. }));
    }
}

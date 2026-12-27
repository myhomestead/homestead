//! Human-in-the-loop Proposals (`proposals/{id}`) linked to AEP-151 Operations.
//!
//! A `Proposal` stages 1..=100 atomic mutations (`ProposalChange`) spanning
//! records, links, collection schemas, and blob deletes. Every proposal is
//! paired 1:1 with an AEP-151 `Operation` (`operations/{id}`) that remains
//! `done: false` until a human approves or rejects it, the caller cancels it,
//! or its 14-day TTL expires.

use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::access::RecordVerb;
use crate::operations::{
    complete_operation_on_tx, insert_operation_on_tx, problem_error,
    update_operation_metadata_on_tx, Operation,
};
use crate::policy::{ActorContext, Decision};
use crate::schema::Collection;
use crate::store::{
    collection_for_conn, create_in_parent_on_tx, delete_collection_on_tx, diff_merge_patch,
    get_row_by_path, link_on_tx, register_collection_on_tx, set_deleted_by_path_on_tx,
    unlink_on_tx, update_by_path_on_tx, update_collection_on_tx, Resource, Store, UndoReport,
};
use crate::{ids, timefmt, Access, Error, Principal, Result};

pub const MAX_PENDING_PER_ACTOR: i64 = 50;
pub const MAX_CHANGES_PER_PROPOSAL: usize = 100;
pub const DEFAULT_TTL_DAYS: i64 = 14;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS proposals (
    id                 TEXT PRIMARY KEY,
    operation_id       TEXT NOT NULL UNIQUE,
    status             TEXT NOT NULL,
    title              TEXT NOT NULL DEFAULT '',
    reason             TEXT NOT NULL DEFAULT '',
    policy_reason      TEXT NOT NULL DEFAULT '',
    derived_from       TEXT NOT NULL DEFAULT '[]',
    changes            TEXT NOT NULL,
    proposed_by        TEXT NOT NULL,
    acting_person      TEXT,
    target_owner       TEXT NOT NULL DEFAULT 'household',
    approvers          TEXT NOT NULL DEFAULT '[]',
    decided_by         TEXT,
    decision_note      TEXT,
    edited_by_approver INTEGER NOT NULL DEFAULT 0,
    undo_log_json      TEXT,
    undone_by          TEXT,
    undone_time        TEXT,
    create_time        TEXT NOT NULL,
    update_time        TEXT NOT NULL,
    expire_time        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS proposals_by_status ON proposals (status, create_time DESC);
CREATE INDEX IF NOT EXISTS proposals_by_proposer ON proposals (proposed_by, status);

CREATE TABLE IF NOT EXISTS proposal_comments (
    id          TEXT PRIMARY KEY,
    proposal_id TEXT NOT NULL,
    author      TEXT NOT NULL,
    kind        TEXT NOT NULL DEFAULT 'comment',
    body        TEXT NOT NULL,
    create_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS proposal_comments_by_proposal
    ON proposal_comments (proposal_id, create_time ASC, id ASC);
"#;

/// One atomic mutation inside a `Proposal`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ProposalChange {
    RecordCreate {
        collection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        body: Value,
    },
    RecordUpdate {
        path: String,
        patch: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_etag: Option<String>,
    },
    RecordDelete {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_etag: Option<String>,
        #[serde(default)]
        force: bool,
    },
    RecordUndelete {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_etag: Option<String>,
    },
    LinkCreate {
        from_path: String,
        relation: String,
        to_path: String,
    },
    LinkDelete {
        from_path: String,
        relation: String,
        to_path: String,
    },
    SchemaCreate {
        spec: Box<Collection>,
    },
    SchemaUpdate {
        name: String,
        patch: Value,
    },
    SchemaDelete {
        name: String,
        #[serde(default)]
        force: bool,
    },
    BlobDelete {
        path: String,
    },
    ActionInvoke {
        action_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collection: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        record_id: Option<String>,
        #[serde(default)]
        input: Value,
    },
    BlueprintApply {
        /// Manifest YAML string or JSON object (`homestead/v1`).
        manifest: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        options: Option<crate::manifest::PlanOptions>,
    },
}

/// A comment or review-loop event attached to a `Proposal`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposalComment {
    pub id: String,
    pub proposal_id: String,
    pub author: String,
    /// `"comment" | "request_changes" | "revision" | "undo"`.
    pub kind: String,
    pub body: String,
    pub create_time: String,
}

/// Internal undo entry recorded atomically when a proposal is approved.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ProposalUndoEntry {
    DeleteCreated {
        path: String,
    },
    RestoreRecord {
        path: String,
        prior_data: Map<String, Value>,
        prior_owner: String,
        prior_deleted: bool,
    },
    UndeleteRecord {
        path: String,
    },
    DeleteUndeleted {
        path: String,
    },
    UnlinkCreated {
        from_path: String,
        relation: String,
        to_path: String,
    },
    RelinkDeleted {
        from_path: String,
        relation: String,
        to_path: String,
    },
}

/// A staged Proposal resource (`proposals/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub path: String,
    pub id: String,
    pub operation: String,
    pub operation_id: String,
    pub status: String,
    pub title: String,
    pub reason: String,
    pub policy_reason: String,
    pub derived_from: Vec<String>,
    pub changes: Vec<ProposalChange>,
    pub proposed_by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_person: Option<String>,
    pub target_owner: String,
    /// Optional routing metadata naming suggested approver subjects (`users/{id}`, `groups/{id}`, `superusers/{id}`).
    /// Exposed as `proposal.approvers` in `policy.approve` CEL expressions; does not grant authority by itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approvers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    pub edited_by_approver: bool,
    #[serde(default)]
    pub can_undo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undone_time: Option<String>,
    pub create_time: String,
    pub update_time: String,
    pub expire_time: String,
}

/// Detailed view returned by `GET /v1/proposals/{id}` including live snapshots
/// for targeted records and the review comment thread.
#[derive(Debug, Clone, Serialize)]
pub struct ProposalDetail {
    #[serde(flatten)]
    pub proposal: Proposal,
    pub current_snapshots: Map<String, Value>,
    #[serde(default)]
    pub comments: Vec<ProposalComment>,
}

/// Input for creating a proposal + linked AEP-151 operation.
#[derive(Debug, Clone, Default)]
pub struct CreateProposalInput {
    pub title: String,
    pub reason: String,
    pub policy_reason: String,
    pub derived_from: Vec<String>,
    pub changes: Vec<ProposalChange>,
    /// Optional routing hints (`users/{id}`, `groups/{id}`, `superusers/{id}`).
    pub approvers: Vec<String>,
    /// When `true` (used by standard single-resource endpoints returning `202`),
    /// the completed `Operation.response` unwraps `results[0]` directly so
    /// `hs.<coll>.create(..., { wait: true })` resolves to the created resource.
    pub unwrap_single: bool,
}

/// Input for revising a proposal (`POST /v1/proposals/{id}:revise`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReviseProposalInput {
    pub changes: Vec<ProposalChange>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

/// Options accepted by `POST /v1/proposals/{id}:approve`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ApproveProposalOptions {
    /// Optional replacement change list edited inline by the human approver.
    pub edits: Option<Vec<ProposalChange>>,
    /// Optional human decision note.
    pub note: Option<String>,
    /// Skip `base_etag` conflict checks when `true`.
    #[serde(default)]
    pub force: bool,
}

/// Post-commit summary of each applied change for server side-effects
/// (embeddings, QuickJS triggers, IDE file refresh).
#[derive(Debug, Clone)]
pub enum AppliedChange {
    Record {
        op: &'static str,
        resource: Box<Resource>,
    },
    SchemaChanged,
    LinkOrBlob,
}

fn parse_record_path_parts(path: &str) -> Result<(String, String)> {
    let parsed = crate::paths::parse_resource_path(path)?;
    Ok((parsed.collection.clone(), parsed.full_path()))
}

fn parse_ref_index(raw: &str) -> Option<usize> {
    raw.strip_prefix("$ref:")
        .and_then(|n| n.parse::<usize>().ok())
}

fn resolve_refs_in_value(val: &Value, created_paths: &[Option<String>], current_idx: usize) -> Result<Value> {
    match val {
        Value::String(s) => {
            if let Some(ref_idx) = parse_ref_index(s) {
                if ref_idx >= current_idx {
                    return Err(Error::invalid(format!(
                        "$ref:{ref_idx} must point to an earlier change (< {current_idx})"
                    )));
                }
                let resolved = created_paths
                    .get(ref_idx)
                    .and_then(|p| p.as_deref())
                    .ok_or_else(|| {
                        Error::invalid(format!(
                            "$ref:{ref_idx} does not refer to a record_create change"
                        ))
                    })?;
                Ok(Value::String(resolved.to_string()))
            } else {
                Ok(Value::String(s.clone()))
            }
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(resolve_refs_in_value(item, created_paths, current_idx)?);
            }
            Ok(Value::Array(out))
        }
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), resolve_refs_in_value(v, created_paths, current_idx)?);
            }
            Ok(Value::Object(out))
        }
        other => Ok(other.clone()),
    }
}

fn resolve_path_ref(raw: &str, created_paths: &[Option<String>], current_idx: usize) -> Result<String> {
    if let Some(ref_idx) = parse_ref_index(raw) {
        if ref_idx >= current_idx {
            return Err(Error::invalid(format!(
                "$ref:{ref_idx} must point to an earlier change (< {current_idx})"
            )));
        }
        created_paths
            .get(ref_idx)
            .and_then(|p| p.clone())
            .ok_or_else(|| {
                Error::invalid(format!(
                    "$ref:{ref_idx} does not refer to a record_create change"
                ))
            })
    } else {
        Ok(raw.to_string())
    }
}

fn check_ref_syntax_in_value(val: &Value, current_idx: usize, created_owners: &[Option<String>]) -> Result<()> {
    match val {
        Value::String(s) => {
            if let Some(ref_idx) = parse_ref_index(s) {
                if ref_idx >= current_idx || created_owners.get(ref_idx).and_then(|o| o.as_ref()).is_none() {
                    return Err(Error::invalid(format!(
                        "$ref:{ref_idx} must reference an earlier record_create change"
                    )));
                }
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                check_ref_syntax_in_value(item, current_idx, created_owners)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for v in map.values() {
                check_ref_syntax_in_value(v, current_idx, created_owners)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn auto_title(changes: &[ProposalChange]) -> String {
    if changes.len() == 1 {
        match &changes[0] {
            ProposalChange::RecordCreate { collection, .. } => format!("Create record in {collection}"),
            ProposalChange::RecordUpdate { path, .. } => format!("Update {path}"),
            ProposalChange::RecordDelete { path, .. } => format!("Delete {path}"),
            ProposalChange::RecordUndelete { path, .. } => format!("Restore {path}"),
            ProposalChange::LinkCreate {
                from_path,
                relation,
                to_path,
            } => format!("Link {from_path} —{relation}→ {to_path}"),
            ProposalChange::LinkDelete {
                from_path,
                relation,
                to_path,
            } => format!("Unlink {from_path} —{relation}→ {to_path}"),
            ProposalChange::SchemaCreate { spec } => format!("Create collection \"{}\"", spec.name),
            ProposalChange::SchemaUpdate { name, .. } => format!("Update collection \"{name}\""),
            ProposalChange::SchemaDelete { name, .. } => format!("Delete collection \"{name}\""),
            ProposalChange::BlobDelete { path } => format!("Delete {path}"),
            ProposalChange::ActionInvoke {
                action_id,
                collection,
                record_id,
                ..
            } => match (collection, record_id) {
                (Some(c), Some(r)) => format!("Run action {action_id} on {c}/{r}"),
                (Some(c), None) => format!("Run action {action_id} on {c}"),
                _ => format!("Run action {action_id}"),
            },
            ProposalChange::BlueprintApply { manifest, .. } => {
                let id = decode_manifest_value(manifest)
                    .map(|m| m.blueprint.id)
                    .unwrap_or_else(|_| "blueprint".into());
                format!("Apply blueprint \"{id}\"")
            }
        }
    } else {
        format!("Proposed batch ({} changes)", changes.len())
    }
}

fn decode_manifest_value(raw: &Value) -> Result<crate::ManifestV1> {
    match raw {
        Value::String(s) => crate::parse_manifest(s),
        Value::Object(_) => {
            let text = serde_json::to_string(raw)
                .map_err(|e| Error::invalid(format!("invalid manifest object: {e}")))?;
            crate::parse_manifest(&text)
        }
        _ => Err(Error::invalid(
            "`manifest` must be a YAML/JSON string or JSON object",
        )),
    }
}

fn normalize_approvers(raw: Vec<String>) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in raw {
        let s = entry.trim();
        if s.is_empty() {
            continue;
        }
        let valid = s
            .strip_prefix("users/")
            .or_else(|| s.strip_prefix("groups/"))
            .or_else(|| s.strip_prefix("superusers/"))
            .is_some_and(|rest| !rest.is_empty() && !rest.contains('/'));
        if !valid {
            return Err(Error::invalid(format!(
                "invalid approver subject \"{s}\": expected users/{{id}}, groups/{{id}}, or superusers/{{id}}"
            )));
        }
        if !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    }
    if out.len() > 50 {
        return Err(Error::invalid("proposal supports at most 50 approvers"));
    }
    Ok(out)
}

fn merge_json_patch_preview(base: &Value, patch: &Value) -> Value {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            let mut merged = base_map.clone();
            for (k, v) in patch_map {
                if v.is_null() {
                    merged.remove(k);
                } else if let Some(existing) = merged.get(k) {
                    merged.insert(k.clone(), merge_json_patch_preview(existing, v));
                } else {
                    merged.insert(k.clone(), v.clone());
                }
            }
            Value::Object(merged)
        }
        (_, p) => p.clone(),
    }
}

fn proposal_cel_value(proposal: &Proposal) -> Value {
    json!({
        "id": proposal.id,
        "path": proposal.path,
        "status": proposal.status,
        "title": proposal.title,
        "reason": proposal.reason,
        "policy_reason": proposal.policy_reason,
        "proposed_by": proposal.proposed_by,
        "acting_person": proposal.acting_person,
        "target_owner": proposal.target_owner,
        "approvers": proposal.approvers,
    })
}

fn can_view_proposal_parts(who: &Principal, target_owner: &str, proposed_by: &str) -> bool {
    match who {
        Principal::Anonymous => false,
        Principal::Superuser { id, .. } => {
            let my_path = format!("superusers/{id}");
            !target_owner.starts_with("users/")
                || target_owner == my_path
                || proposed_by == my_path
        }
        Principal::User { id, .. } => {
            let my_path = format!("users/{id}");
            target_owner == my_path || proposed_by == my_path
        }
        Principal::App { scopes, .. } => {
            if proposed_by == who.path() {
                return true;
            }
            let has_proposals_read =
                scopes.iter().any(|s| s == "proposals:read" || s == "proposals:decide");
            has_proposals_read && !target_owner.starts_with("users/")
        }
    }
}

fn can_view_proposal_conn(conn: &Connection, who: &Principal, p: &Proposal) -> bool {
    if can_view_proposal_parts(who, &p.target_owner, &p.proposed_by) {
        return true;
    }
    if let Principal::User { id, .. } = who {
        let my_path = format!("users/{id}");
        if p.acting_person.as_deref() == Some(my_path.as_str()) {
            return true;
        }
        if let Some(gid) = p.target_owner.strip_prefix("groups/") {
            if crate::groups::is_group_manager_conn(conn, &my_path, gid).unwrap_or(false) {
                return true;
            }
        }
        if require_approval_authority_conn(conn, who, p).is_ok() {
            return true;
        }
    }
    false
}

/// Checks whether `who` may view a serialized `Proposal` snapshot from the `changes` feed
/// without DB context (legacy helper; prefer [`Store::can_view_proposal_snapshot`] for full
/// multi-tenant group manager and `policy.approve` visibility).
pub fn can_view_proposal_snapshot(who: &Principal, snapshot: &Value) -> bool {
    let target_owner = snapshot
        .get("target_owner")
        .and_then(Value::as_str)
        .unwrap_or("household");
    let proposed_by = snapshot
        .get("proposed_by")
        .and_then(Value::as_str)
        .unwrap_or("");
    can_view_proposal_parts(who, target_owner, proposed_by)
}

fn require_approval_authority_conn(
    conn: &Connection,
    who: &Principal,
    proposal: &Proposal,
) -> Result<String> {
    let target_owner = proposal.target_owner.as_str();
    match who {
        Principal::Anonymous => {
            return Err(Error::PermissionDenied(
                "authentication required to decide proposals".into(),
            ));
        }
        Principal::App { id, scopes, .. } => {
            if !scopes.iter().any(|s| s == "proposals:decide") {
                return Err(Error::PermissionDenied(
                    "only signed-in humans or apps with proposals:decide can approve or reject proposals"
                        .into(),
                ));
            }
            if !crate::auth::is_non_agent_app_conn(conn, id)? {
                return Err(Error::PermissionDenied(
                    "agent tokens cannot approve or reject proposals".into(),
                ));
            }
            let my_path = who.path();
            if proposal.proposed_by == my_path {
                return Err(Error::PermissionDenied(
                    "an app cannot approve or reject its own proposal".into(),
                ));
            }
            if target_owner.starts_with("users/") {
                return Err(Error::PermissionDenied(format!(
                    "only {target_owner} can decide proposals for their private records"
                )));
            }
        }
        Principal::Superuser { .. } | Principal::User { .. } => {}
    }

    let actor = crate::access::actor_context_conn(conn, who)?;
    if actor.is_agent {
        return Err(Error::PermissionDenied(
            "agent tokens cannot approve or reject proposals".into(),
        ));
    }

    let proposal_cel = proposal_cel_value(proposal);
    let ref_resolver = |path: &str| -> Option<Value> {
        get_row_by_path(conn, path).ok().map(|r| r.to_json())
    };

    let mut has_admin_only_change = false;
    let mut any_not_allowed = false;
    let mut any_needs_default = false;

    for change in &proposal.changes {
        let (coll_name, record_json, next_json, input_json, changed_fields) = match change {
            ProposalChange::RecordCreate {
                collection,
                parent,
                body,
                ..
            } => {
                let mut next = body.clone();
                if let Some(obj) = next.as_object_mut() {
                    obj.entry("owner".to_string())
                        .or_insert_with(|| Value::String(proposal.target_owner.clone()));
                    if let Some(p) = parent.as_deref().filter(|s| !s.is_empty()) {
                        obj.entry("parent".to_string())
                            .or_insert_with(|| Value::String(p.to_string()));
                    }
                }
                let changed = body
                    .as_object()
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                (Some(collection.clone()), None, Some(next), None, changed)
            }
            ProposalChange::RecordUpdate { path, patch, .. } => {
                let (coll, rec) = match parse_record_path_parts(path) {
                    Ok((c, full)) => (
                        Some(c),
                        get_row_by_path(conn, &full).ok().map(|r| r.to_json()),
                    ),
                    Err(_) => (None, None),
                };
                let next = match &rec {
                    Some(existing) => merge_json_patch_preview(existing, patch),
                    None => patch.clone(),
                };
                let changed = patch
                    .as_object()
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                (coll, rec, Some(next), None, changed)
            }
            ProposalChange::RecordDelete { path, .. }
            | ProposalChange::RecordUndelete { path, .. } => {
                let (coll, rec) = match parse_record_path_parts(path) {
                    Ok((c, full)) => (
                        Some(c),
                        get_row_by_path(conn, &full).ok().map(|r| r.to_json()),
                    ),
                    Err(_) => (None, None),
                };
                (coll, rec, None, None, Vec::new())
            }
            ProposalChange::LinkCreate { from_path, .. }
            | ProposalChange::LinkDelete { from_path, .. } => {
                if let Ok((c, full)) = parse_record_path_parts(from_path) {
                    let rec = get_row_by_path(conn, &full).ok().map(|r| r.to_json());
                    (Some(c), rec, None, None, Vec::new())
                } else if let Some(ref_idx) = parse_ref_index(from_path) {
                    if let Some(ProposalChange::RecordCreate { collection, .. }) =
                        proposal.changes.get(ref_idx)
                    {
                        (Some(collection.clone()), None, None, None, Vec::new())
                    } else {
                        (None, None, None, None, Vec::new())
                    }
                } else {
                    (None, None, None, None, Vec::new())
                }
            }
            ProposalChange::ActionInvoke {
                collection,
                record_id,
                input,
                ..
            } => {
                if let Some(coll) = collection {
                    let rec = record_id.as_deref().and_then(|rid| {
                        let p = if rid.contains('/') {
                            rid.to_string()
                        } else {
                            format!("{coll}/{rid}")
                        };
                        get_row_by_path(conn, &p).ok().map(|r| r.to_json())
                    });
                    (Some(coll.clone()), rec, None, Some(input.clone()), Vec::new())
                } else {
                    has_admin_only_change = true;
                    (None, None, None, Some(input.clone()), Vec::new())
                }
            }
            ProposalChange::SchemaCreate { .. }
            | ProposalChange::SchemaUpdate { .. }
            | ProposalChange::SchemaDelete { .. }
            | ProposalChange::BlobDelete { .. }
            | ProposalChange::BlueprintApply { .. } => {
                has_admin_only_change = true;
                (None, None, None, None, Vec::new())
            }
        };

        if let Some(coll_name) = coll_name {
            let approve_policy = collection_for_conn(conn, &coll_name)
                .ok()
                .and_then(|c| c.policy)
                .and_then(|p| p.approve);
            if let Some(ap) = approve_policy {
                let ctx = crate::policy::PolicyEvalContext {
                    actor: &actor,
                    record: record_json.as_ref(),
                    next: next_json.as_ref(),
                    input: input_json.as_ref(),
                    changed_fields: &changed_fields,
                    ref_resolver: Some(&ref_resolver),
                    grant_checker: None,
                };
                match crate::policy::evaluate_approve_policy(&ap, &ctx, &proposal_cel)? {
                    crate::policy::ApprovePolicyOutcome::Denied(rule) => {
                        return Err(Error::PermissionDenied(format!(
                            "approval denied by collection `{coll_name}` approve.deny policy ({rule})"
                        )));
                    }
                    crate::policy::ApprovePolicyOutcome::Allowed => {}
                    crate::policy::ApprovePolicyOutcome::NotAllowed => {
                        any_not_allowed = true;
                    }
                    crate::policy::ApprovePolicyOutcome::NoRule => {
                        any_needs_default = true;
                    }
                }
            } else {
                any_needs_default = true;
            }
        } else {
            any_needs_default = true;
        }
    }

    match who {
        Principal::Anonymous => unreachable!(),
        Principal::Superuser { id, .. } => {
            let my_path = format!("superusers/{id}");
            if target_owner.starts_with("users/") && target_owner != my_path {
                return Err(Error::PermissionDenied(format!(
                    "only {target_owner} can decide proposals for their private records"
                )));
            }
            Ok(my_path)
        }
        Principal::App { .. } => Ok(who.path()),
        Principal::User { id, .. } => {
            let my_path = format!("users/{id}");
            if has_admin_only_change {
                return Err(Error::PermissionDenied(
                    "only a superuser can decide schema, blueprint, blob, or global action proposals"
                        .into(),
                ));
            }
            if target_owner.starts_with("users/") && target_owner != my_path {
                return Err(Error::PermissionDenied(format!(
                    "only {target_owner} can decide proposals for their private records"
                )));
            }
            // Option A direct self-approval guard: block a user from approving a proposal
            // they submitted directly on a shared record (delegated agents have
            // `proposed_by = apps/...` and remain approvable by their user unless blocked
            // by an explicit `policy.approve.deny` rule).
            if proposal.proposed_by == my_path && !target_owner.starts_with("users/") {
                return Err(Error::PermissionDenied(
                    "you cannot approve a proposal you submitted directly on a shared record; ask another authorized reviewer"
                        .into(),
                ));
            }
            if any_not_allowed {
                return Err(Error::PermissionDenied(
                    "you do not satisfy the collection's approve.allow policy for this proposal"
                        .into(),
                ));
            }
            if any_needs_default {
                let is_owner = target_owner == my_path;
                let is_group_mgr = target_owner
                    .strip_prefix("groups/")
                    .map(|gid| crate::groups::is_group_manager_conn(conn, &my_path, gid))
                    .transpose()?
                    .unwrap_or(false);
                if !is_owner && !is_group_mgr {
                    return Err(Error::PermissionDenied(
                        "only a superuser, the record owner, a manager of the owning group, or a policy-designated approver can decide this proposal"
                            .into(),
                    ));
                }
            }
            Ok(my_path)
        }
    }
}

pub(crate) fn append_proposal_change(
    tx: &Connection,
    prop: &Proposal,
    actor: &str,
    revision: i64,
    change_op: &str,
    now: &str,
) -> Result<()> {
    let snap = serde_json::to_string(prop)
        .map_err(|e| Error::Internal(format!("can't serialize proposal snapshot: {e}")))?;
    tx.execute(
        "INSERT INTO changes (collection, parent, id, path, revision, op, actor, person, patch, snapshot, time)
         VALUES ('proposals', '', ?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?7)",
        params![prop.id, prop.path, revision, change_op, actor, snap, now],
    )?;
    Ok(())
}

pub(crate) fn append_proposal_change_by_id(
    tx: &Connection,
    prop_id: &str,
    actor: &str,
    revision: i64,
    change_op: &str,
    now: &str,
) -> Result<()> {
    let prop = get_proposal_row(tx, prop_id)?;
    append_proposal_change(tx, &prop, actor, revision, change_op, now)
}

const PROPOSAL_SELECT: &str = "SELECT id, operation_id, status, title, reason, policy_reason, derived_from,
        changes, proposed_by, acting_person, target_owner, decided_by,
        decision_note, edited_by_approver, create_time, update_time, expire_time,
        undo_log_json, undone_by, undone_time, approvers
 FROM proposals";

fn row_to_proposal(r: &rusqlite::Row<'_>) -> rusqlite::Result<Proposal> {
    let id: String = r.get(0)?;
    let operation_id: String = r.get(1)?;
    let status: String = r.get(2)?;
    let derived_s: String = r.get(6)?;
    let changes_s: String = r.get(7)?;
    let edited: i64 = r.get(13)?;
    let undo_log_s: Option<String> = r.get(17)?;
    let undone_by: Option<String> = r.get(18)?;
    let undone_time: Option<String> = r.get(19)?;
    let approvers_s: String = r.get(20)?;
    let has_undo_entries = undo_log_s
        .as_deref()
        .and_then(|s| serde_json::from_str::<Vec<ProposalUndoEntry>>(s).ok())
        .is_some_and(|v| !v.is_empty());
    let can_undo = status == "approved" && undone_time.is_none() && has_undo_entries;
    Ok(Proposal {
        path: format!("proposals/{id}"),
        id,
        operation: format!("operations/{operation_id}"),
        operation_id,
        status,
        title: r.get(3)?,
        reason: r.get(4)?,
        policy_reason: r.get(5)?,
        derived_from: serde_json::from_str(&derived_s).unwrap_or_default(),
        changes: serde_json::from_str(&changes_s).unwrap_or_default(),
        proposed_by: r.get(8)?,
        acting_person: r.get(9)?,
        target_owner: r.get(10)?,
        approvers: serde_json::from_str(&approvers_s).unwrap_or_default(),
        decided_by: r.get(11)?,
        decision_note: r.get(12)?,
        edited_by_approver: edited != 0,
        can_undo,
        undone_by,
        undone_time,
        create_time: r.get(14)?,
        update_time: r.get(15)?,
        expire_time: r.get(16)?,
    })
}

pub(crate) fn get_proposal_row_conn(conn: &Connection, id: &str) -> Result<Proposal> {
    get_proposal_row(conn, id)
}

fn get_proposal_row(conn: &Connection, id: &str) -> Result<Proposal> {
    conn.query_row(
        &format!("{PROPOSAL_SELECT} WHERE id = ?1"),
        params![id],
        row_to_proposal,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("proposals/{id} not found")))
}

fn list_proposal_comments_conn(conn: &Connection, proposal_id: &str) -> Result<Vec<ProposalComment>> {
    let mut stmt = conn.prepare(
        "SELECT id, proposal_id, author, kind, body, create_time
         FROM proposal_comments
         WHERE proposal_id = ?1
         ORDER BY create_time ASC, rowid ASC",
    )?;
    let rows = stmt
        .query_map(params![proposal_id], |r| {
            Ok(ProposalComment {
                id: r.get(0)?,
                proposal_id: r.get(1)?,
                author: r.get(2)?,
                kind: r.get(3)?,
                body: r.get(4)?,
                create_time: r.get(5)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn insert_proposal_comment_on_tx(
    tx: &Connection,
    proposal_id: &str,
    author: &str,
    kind: &str,
    body: &str,
    now: &str,
) -> Result<ProposalComment> {
    let id = ids::generate("pc");
    tx.execute(
        "INSERT INTO proposal_comments (id, proposal_id, author, kind, body, create_time)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, proposal_id, author, kind, body, now],
    )?;
    Ok(ProposalComment {
        id,
        proposal_id: proposal_id.to_string(),
        author: author.to_string(),
        kind: kind.to_string(),
        body: body.to_string(),
        create_time: now.to_string(),
    })
}

fn next_proposal_change_revision(tx: &Connection, prop_id: &str) -> i64 {
    tx.query_row(
        "SELECT COALESCE(MAX(revision), 1) + 1 FROM changes WHERE collection = 'proposals' AND id = ?1",
        params![prop_id],
        |r| r.get(0),
    )
    .unwrap_or(2)
}

fn merge_schema_patch(existing: &Collection, patch: &Value) -> Result<Collection> {
    let Some(obj) = patch.as_object() else {
        return Err(Error::invalid("schema update patch must be a JSON object"));
    };
    let mut merged = existing.clone();
    if let Some(v) = obj.get("name").and_then(Value::as_str) {
        if v != existing.name {
            return Err(Error::invalid(
                "collection name in patch must match target collection",
            ));
        }
    }
    if let Some(v) = obj.get("type_name").and_then(Value::as_str) {
        merged.type_name = v.to_string();
    }
    if let Some(v) = obj.get("id_prefix").and_then(Value::as_str) {
        merged.id_prefix = v.to_string();
    }
    if let Some(v) = obj.get("description").and_then(Value::as_str) {
        merged.description = v.to_string();
    }
    if let Some(fields_val) = obj.get("fields") {
        merged.fields = serde_json::from_value(fields_val.clone())
            .map_err(|e| Error::invalid(format!("fields aren't valid: {e}")))?;
    }
    if let Some(policy_val) = obj.get("policy") {
        merged.policy = if policy_val.is_null() {
            None
        } else {
            Some(
                serde_json::from_value(policy_val.clone())
                    .map_err(|e| Error::invalid(format!("policy isn't valid: {e}")))?,
            )
        };
    }
    Ok(merged)
}

impl Store {
    /// Lazily flips any expired `pending` proposals to `expired` and completes
    /// their linked AEP-151 Operations with a `408` error.
    pub fn sweep_expired_proposals(&self) -> Result<usize> {
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let expired: Vec<(String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, operation_id FROM proposals
                 WHERE status IN ('pending', 'needs_revision') AND expire_time <= ?1",
            )?;
            let rows = stmt
                .query_map(params![now], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };
        if expired.is_empty() {
            return Ok(0);
        }
        let err = problem_error(
            408,
            "Proposal expired",
            format!("proposal expired after {DEFAULT_TTL_DAYS} days without human review"),
        );
        for (prop_id, op_id) in &expired {
            tx.execute(
                "UPDATE proposals SET status = 'expired', update_time = ?2 WHERE id = ?1",
                params![prop_id, now],
            )?;
            let rev = next_proposal_change_revision(&tx, prop_id);
            append_proposal_change_by_id(&tx, prop_id, "system", rev, "update", &now)?;
            let _ = complete_operation_on_tx(&tx, op_id, None, Some(&err), &now)?;
        }
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        Ok(expired.len())
    }

    /// Validates, policy-checks, and persists a new `Proposal` + linked AEP-151 `Operation`.
    /// Rejects immediately with `403 PermissionDenied` if any change evaluates to `Decision::Deny`,
    /// `429 ResourceExhausted` if the caller already has 50 pending proposals, or
    /// `400 InvalidArgument` for mixed owners / invalid targets.
    pub fn create_proposal(
        &self,
        who: &Principal,
        actor: &ActorContext,
        input: CreateProposalInput,
    ) -> Result<(Proposal, Operation)> {
        if input.changes.is_empty() {
            return Err(Error::invalid("proposal must contain at least one change"));
        }
        if input.changes.len() > MAX_CHANGES_PER_PROPOSAL {
            return Err(Error::invalid(format!(
                "proposal supports at most {MAX_CHANGES_PER_PROPOSAL} changes"
            )));
        }
        let _ = self.sweep_expired_proposals();

        // Enforce runaway-agent cap: max 50 open proposals per proposed_by principal.
        let pending_count: i64 = self.conn().query_row(
            "SELECT COUNT(*) FROM proposals
             WHERE proposed_by = ?1 AND status IN ('pending', 'needs_revision')",
            params![actor.path],
            |r| r.get(0),
        )?;
        if pending_count >= MAX_PENDING_PER_ACTOR {
            return Err(Error::ResourceExhausted(format!(
                "{} already has {pending_count} pending proposals (limit {MAX_PENDING_PER_ACTOR})",
                actor.path
            )));
        }

        let (normalized_changes, final_owner, collected_policy_reasons) =
            self.validate_and_normalize_proposal_changes(who, actor, input.changes)?;
        let approvers = normalize_approvers(input.approvers)?;

        let title = if input.title.trim().is_empty() {
            auto_title(&normalized_changes)
        } else {
            input.title.trim().to_string()
        };
        let policy_reason = if !input.policy_reason.trim().is_empty() {
            input.policy_reason.trim().to_string()
        } else if !collected_policy_reasons.is_empty() {
            collected_policy_reasons.join("; ")
        } else {
            "explicit proposal".to_string()
        };

        let prop_id = ids::generate("pr");
        let op_id = ids::generate("op");
        let now_dt = Utc::now();
        let now = now_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let expire_time = (now_dt + Duration::days(DEFAULT_TTL_DAYS))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();

        let derived_json = serde_json::to_string(&input.derived_from)
            .map_err(|e| Error::Internal(format!("can't serialize derived_from: {e}")))?;
        let changes_json = serde_json::to_string(&normalized_changes)
            .map_err(|e| Error::Internal(format!("can't serialize changes: {e}")))?;
        let approvers_json = serde_json::to_string(&approvers)
            .map_err(|e| Error::Internal(format!("can't serialize approvers: {e}")))?;

        let op_meta = json!({
            "kind": "proposal_approval",
            "proposal": format!("proposals/{prop_id}"),
            "status": "pending",
            "actor": actor.path,
            "reason": policy_reason,
            "title": title,
            "unwrap_single": input.unwrap_single,
            "create_time": now,
            "update_time": now,
        });

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO proposals (
                id, operation_id, status, title, reason, policy_reason, derived_from,
                changes, proposed_by, acting_person, target_owner, approvers, decided_by,
                decision_note, edited_by_approver, create_time, update_time, expire_time
             ) VALUES (?1, ?2, 'pending', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, 0, ?12, ?12, ?13)",
            params![
                prop_id,
                op_id,
                title,
                input.reason.trim(),
                policy_reason,
                derived_json,
                changes_json,
                actor.path,
                actor.person,
                final_owner,
                approvers_json,
                now,
                expire_time
            ],
        )?;
        let op = insert_operation_on_tx(
            &tx,
            &op_id,
            "proposal_approval",
            &actor.path,
            &op_meta,
            Some(&prop_id),
            &now,
        )?;
        let prop = get_proposal_row(&tx, &prop_id)?;
        append_proposal_change(&tx, &prop, &actor.path, 1, "create", &now)?;
        let proposal_outbox = crate::hooks::enqueue_proposal_hooks_on_tx(
            &tx,
            crate::hooks::HookEvent::AfterProposalCreate,
            &prop,
            actor,
        )?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        if !proposal_outbox.is_empty() {
            self.notify_outbox_invocations(&proposal_outbox);
        }
        Ok((prop, op))
    }

    fn validate_and_normalize_proposal_changes(
        &self,
        who: &Principal,
        actor: &ActorContext,
        raw_changes: Vec<ProposalChange>,
    ) -> Result<(Vec<ProposalChange>, String, Vec<String>)> {
        let mut normalized_changes = Vec::with_capacity(raw_changes.len());
        let mut created_owners: Vec<Option<String>> = vec![None; raw_changes.len()];
        let mut target_owner: Option<String> = None;
        let mut collected_policy_reasons: Vec<String> = Vec::new();
        let mut pending_schema_creates: Vec<String> = Vec::new();

        let mut check_owner = |owner: String| -> Result<()> {
            match &target_owner {
                None => {
                    target_owner = Some(owner);
                    Ok(())
                }
                Some(existing) if existing == &owner => Ok(()),
                Some(existing) => Err(Error::invalid(format!(
                    "proposal cannot mix target owners \"{existing}\" and \"{owner}\""
                ))),
            }
        };

        let input_len = raw_changes.len();
        for (idx, change) in raw_changes.into_iter().enumerate() {
            match change {
                ProposalChange::RecordCreate {
                    collection,
                    parent,
                    id,
                    body,
                } => {
                    if !body.is_object() {
                        return Err(Error::invalid("record_create body must be a JSON object"));
                    }
                    check_ref_syntax_in_value(&body, idx, &created_owners)?;
                    let parent_str = parent.as_deref().unwrap_or("");
                    let default_owner = if parent_str.is_empty() {
                        "household".to_string()
                    } else if let Some(ref_idx) = parse_ref_index(parent_str) {
                        if ref_idx >= idx {
                            return Err(Error::invalid(format!(
                                "$ref:{ref_idx} must point to an earlier record_create change"
                            )));
                        }
                        created_owners
                            .get(ref_idx)
                            .and_then(|o| o.clone())
                            .ok_or_else(|| {
                                Error::invalid(format!(
                                    "$ref:{ref_idx} does not refer to a record_create change"
                                ))
                            })?
                    } else {
                        let p_rec = self.get_by_path(parent_str)?;
                        p_rec.owner
                    };
                    let owner = body
                        .get("owner")
                        .and_then(Value::as_str)
                        .unwrap_or(&default_owner)
                        .to_string();
                    who.check_ext(&body)?;
                    // Allow targeting a collection being created earlier in the same batch.
                    let decision = if pending_schema_creates.contains(&collection) {
                        if !who.can_see_owner(&owner)
                            && !crate::schema::owners_match(
                                &owner,
                                &actor.principal,
                                &actor.groups,
                            )
                        {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't write records owned by \"{owner}\"",
                                who.path()
                            )));
                        }
                        crate::policy::scope_decision_for_record(
                            &actor.scopes,
                            &collection,
                            RecordVerb::Create,
                        )
                    } else {
                        let eval_parent = if parse_ref_index(parent_str).is_some() {
                            ""
                        } else {
                            parent_str
                        };
                        self.evaluate_create_policy_in_parent(
                            who,
                            Some(actor),
                            &collection,
                            &collection,
                            eval_parent,
                            &owner,
                            &body,
                        )?
                    };
                    match decision {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't create in {collection}: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(owner.clone())?;
                    created_owners[idx] = Some(owner);
                    normalized_changes.push(ProposalChange::RecordCreate {
                        collection,
                        parent,
                        id,
                        body,
                    });
                }
                ProposalChange::RecordUpdate {
                    path,
                    patch,
                    base_etag,
                } => {
                    if !patch.is_object() {
                        return Err(Error::invalid("record_update patch must be a JSON object"));
                    }
                    check_ref_syntax_in_value(&patch, idx, &created_owners)?;
                    let (coll, full_path) = parse_record_path_parts(&path)?;
                    let rec = self.get_by_path(&full_path)?;
                    who.check_ext(&patch)?;
                    let read_d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        RecordVerb::Read,
                        None,
                    )?;
                    if !read_d.is_allow() {
                        return Err(Error::NotFound(format!("{path} not found")));
                    }
                    let only_ext = patch
                        .as_object()
                        .is_some_and(|o| o.keys().all(|k| k == "ext"));
                    let verb = if only_ext {
                        RecordVerb::Extend
                    } else {
                        RecordVerb::Update
                    };
                    let d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        verb,
                        Some(&patch),
                    )?;
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't update {path}: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(rec.owner.clone())?;
                    let captured_etag = base_etag.or_else(|| Some(rec.etag()));
                    normalized_changes.push(ProposalChange::RecordUpdate {
                        path: rec.path(),
                        patch,
                        base_etag: captured_etag,
                    });
                }
                ProposalChange::RecordDelete {
                    path,
                    base_etag,
                    force,
                } => {
                    let (coll, full_path) = parse_record_path_parts(&path)?;
                    let rec = self.get_by_path(&full_path)?;
                    let read_d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        RecordVerb::Read,
                        None,
                    )?;
                    if !read_d.is_allow() {
                        return Err(Error::NotFound(format!("{path} not found")));
                    }
                    let d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        RecordVerb::Delete,
                        None,
                    )?;
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't delete {path}: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(rec.owner.clone())?;
                    let captured_etag = base_etag.or_else(|| Some(rec.etag()));
                    normalized_changes.push(ProposalChange::RecordDelete {
                        path: rec.path(),
                        base_etag: captured_etag,
                        force,
                    });
                }
                ProposalChange::RecordUndelete { path, base_etag } => {
                    let (coll, full_path) = parse_record_path_parts(&path)?;
                    let rec = self.get_by_path(&full_path)?;
                    let read_d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        RecordVerb::Read,
                        None,
                    )?;
                    if !read_d.is_allow() {
                        return Err(Error::NotFound(format!("{path} not found")));
                    }
                    let d = self.evaluate_record_policy(
                        who,
                        Some(actor),
                        &coll,
                        &coll,
                        &rec,
                        RecordVerb::Delete,
                        None,
                    )?;
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't undelete {path}: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(rec.owner.clone())?;
                    let captured_etag = base_etag.or_else(|| Some(rec.etag()));
                    normalized_changes.push(ProposalChange::RecordUndelete {
                        path: rec.path(),
                        base_etag: captured_etag,
                    });
                }
                ProposalChange::LinkCreate {
                    from_path,
                    relation,
                    to_path,
                } => {
                    if relation.trim().is_empty() {
                        return Err(Error::invalid("link relation must not be empty"));
                    }
                    crate::filter::check_path(&relation)?;
                    let from_owner = self.check_link_endpoint_for_proposal(
                        who,
                        actor,
                        &from_path,
                        idx,
                        &created_owners,
                    )?;
                    let to_owner = self.check_link_endpoint_for_proposal(
                        who,
                        actor,
                        &to_path,
                        idx,
                        &created_owners,
                    )?;
                    // At least one endpoint must allow update/extend/propose.
                    let can_from = self.link_endpoint_mutable_decision(who, actor, &from_path, idx, &created_owners)?;
                    let can_to = self.link_endpoint_mutable_decision(who, actor, &to_path, idx, &created_owners)?;
                    let best = best_of_two(can_from, can_to);
                    match best {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't create link: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(from_owner)?;
                    check_owner(to_owner)?;
                    normalized_changes.push(ProposalChange::LinkCreate {
                        from_path,
                        relation,
                        to_path,
                    });
                }
                ProposalChange::LinkDelete {
                    from_path,
                    relation,
                    to_path,
                } => {
                    if relation.trim().is_empty() {
                        return Err(Error::invalid("link relation must not be empty"));
                    }
                    crate::filter::check_path(&relation)?;
                    let from_owner = self.check_link_endpoint_for_proposal(
                        who,
                        actor,
                        &from_path,
                        idx,
                        &created_owners,
                    )?;
                    let to_owner = self.check_link_endpoint_for_proposal(
                        who,
                        actor,
                        &to_path,
                        idx,
                        &created_owners,
                    )?;
                    let can_from = self.link_endpoint_mutable_decision(who, actor, &from_path, idx, &created_owners)?;
                    let can_to = self.link_endpoint_mutable_decision(who, actor, &to_path, idx, &created_owners)?;
                    let best = best_of_two(can_from, can_to);
                    match best {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(format!(
                                "{} can't delete link: {reason}",
                                who.path()
                            )));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(from_owner)?;
                    check_owner(to_owner)?;
                    normalized_changes.push(ProposalChange::LinkDelete {
                        from_path,
                        relation,
                        to_path,
                    });
                }
                ProposalChange::SchemaCreate { spec } => {
                    let norm = crate::schema::normalize_collection_spec(&spec)?;
                    let d = self.evaluate_schema_policy(who, true);
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(reason));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner("system".to_string())?;
                    pending_schema_creates.push(norm.name.clone());
                    normalized_changes.push(ProposalChange::SchemaCreate {
                        spec: Box::new(norm),
                    });
                }
                ProposalChange::SchemaUpdate { name, patch } => {
                    let existing = self.collection(&name)?;
                    let merged = merge_schema_patch(&existing, &patch)?;
                    crate::schema::normalize_collection_spec(&merged)?;
                    let d = self.evaluate_schema_policy(who, true);
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(reason));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner("system".to_string())?;
                    normalized_changes.push(ProposalChange::SchemaUpdate { name, patch });
                }
                ProposalChange::SchemaDelete { name, force } => {
                    if name == "users" {
                        return Err(Error::FailedPrecondition(
                            "the built-in \"users\" collection cannot be deleted".into(),
                        ));
                    }
                    let _ = self.collection(&name)?;
                    let d = self.evaluate_schema_policy(who, true);
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(reason));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner("system".to_string())?;
                    normalized_changes.push(ProposalChange::SchemaDelete { name, force });
                }
                ProposalChange::BlobDelete { path } => {
                    let id = path.strip_prefix("blobs/").unwrap_or(&path);
                    let blob = self.blob(id)?;
                    if !self.authorize_blob(who, &blob, Access::Read)? {
                        return Err(Error::NotFound(format!("blobs/{id} not found")));
                    }
                    let d = self.evaluate_blob_policy(who, Some(&blob), Some(&blob.owner), Access::Write);
                    match d {
                        Decision::Deny { reason } => {
                            return Err(Error::PermissionDenied(reason));
                        }
                        Decision::RequireProposal { reason } => {
                            collected_policy_reasons.push(reason);
                        }
                        Decision::Allow => {}
                    }
                    check_owner(blob.owner.clone())?;
                    normalized_changes.push(ProposalChange::BlobDelete {
                        path: format!("blobs/{id}"),
                    });
                }
                ProposalChange::ActionInvoke {
                    action_id,
                    collection,
                    record_id,
                    input,
                } => {
                    let action = self.get_action(&action_id)?;
                    let owner = if let (Some(c), Some(r)) =
                        (collection.as_deref(), record_id.as_deref())
                    {
                        if r.contains('/') {
                            self.get_by_path(r)?.owner
                        } else {
                            self.get(c, r)?.owner
                        }
                    } else {
                        "household".to_string()
                    };
                    check_owner(owner)?;
                    normalized_changes.push(ProposalChange::ActionInvoke {
                        action_id: action.id,
                        collection,
                        record_id,
                        input,
                    });
                }
                ProposalChange::BlueprintApply { manifest, options } => {
                    if input_len != 1 {
                        return Err(Error::invalid(
                            "blueprint_apply must be submitted as a standalone single-change proposal",
                        ));
                    }
                    let dec = self.evaluate_schema_policy(who, true);
                    if let Decision::Deny { reason } = dec {
                        return Err(Error::PermissionDenied(reason));
                    }
                    if let Decision::RequireProposal { reason } = dec {
                        collected_policy_reasons.push(reason);
                    }
                    let parsed = decode_manifest_value(&manifest)?;
                    let opts = options.clone().unwrap_or_default();
                    let plan = self.plan_blueprint(&parsed, &opts)?;
                    if plan.has_blocking_conflicts() {
                        let mut field_errors = std::collections::BTreeMap::new();
                        for c in &plan.conflicts {
                            field_errors.insert(
                                c.resource.clone(),
                                format!("{} ({})", c.message, c.resolution),
                            );
                        }
                        return Err(Error::Problem {
                            status: 409,
                            title: "Blueprint Conflict".into(),
                            detail: format!(
                                "blueprint \"{}\" has {} blocking conflict(s)",
                                parsed.blueprint.id,
                                plan.conflicts.len()
                            ),
                            field_errors: Some(field_errors),
                        });
                    }
                    check_owner("system".into())?;
                    normalized_changes.push(ProposalChange::BlueprintApply { manifest, options });
                }
            }
        }

        let final_owner = target_owner.unwrap_or_else(|| "household".into());
        Ok((normalized_changes, final_owner, collected_policy_reasons))
    }

    fn check_link_endpoint_for_proposal(
        &self,
        who: &Principal,
        actor: &ActorContext,
        raw_path: &str,
        idx: usize,
        created_owners: &[Option<String>],
    ) -> Result<String> {
        if let Some(ref_idx) = parse_ref_index(raw_path) {
            if ref_idx >= idx {
                return Err(Error::invalid(format!(
                    "$ref:{ref_idx} must point to an earlier record_create change"
                )));
            }
            return created_owners
                .get(ref_idx)
                .and_then(|o| o.clone())
                .ok_or_else(|| {
                    Error::invalid(format!(
                        "$ref:{ref_idx} does not refer to a record_create change"
                    ))
                });
        }
        let (coll, full_path) = parse_record_path_parts(raw_path)?;
        let rec = self.get_by_path(&full_path)?;
        let read_d = self.evaluate_record_policy(
            who,
            Some(actor),
            &coll,
            &coll,
            &rec,
            RecordVerb::Read,
            None,
        )?;
        if !read_d.is_allow() {
            return Err(Error::NotFound(format!("{raw_path} not found")));
        }
        Ok(rec.owner)
    }

    fn link_endpoint_mutable_decision(
        &self,
        who: &Principal,
        actor: &ActorContext,
        raw_path: &str,
        idx: usize,
        created_owners: &[Option<String>],
    ) -> Result<Decision> {
        if let Some(ref_idx) = parse_ref_index(raw_path) {
            if ref_idx < idx && created_owners.get(ref_idx).and_then(|o| o.as_ref()).is_some() {
                return Ok(Decision::Allow);
            }
            return Ok(Decision::deny("invalid $ref endpoint"));
        }
        let (coll, full_path) = parse_record_path_parts(raw_path)?;
        let rec = self.get_by_path(&full_path)?;
        let upd = self.evaluate_record_policy(
            who,
            Some(actor),
            &coll,
            &coll,
            &rec,
            RecordVerb::Update,
            None,
        )?;
        let ext = self.evaluate_record_policy(
            who,
            Some(actor),
            &coll,
            &coll,
            &rec,
            RecordVerb::Extend,
            None,
        )?;
        Ok(best_of_two(upd, ext))
    }

    /// Lists proposals visible to `who`.
    pub fn list_proposals(
        &self,
        who: &Principal,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<Proposal>> {
        self.list_proposals_filtered(who, status, false, limit)
    }

    /// Lists proposals visible to `who`, optionally restricted to those `who` currently has
    /// authority to decide (`can_decide_only = true`, powering `"Pending My Approval"` queues).
    pub fn list_proposals_filtered(
        &self,
        who: &Principal,
        status: Option<&str>,
        can_decide_only: bool,
        limit: i64,
    ) -> Result<Vec<Proposal>> {
        let _ = self.sweep_expired_proposals();
        let limit = limit.clamp(1, 200);
        let conn = self.conn();
        let mut sql = format!("{PROPOSAL_SELECT} WHERE 1=1");
        let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(st) = status.map(str::trim).filter(|s| !s.is_empty()) {
            sql.push_str(" AND status = ?");
            params_vec.push(rusqlite::types::Value::Text(st.to_string()));
        }
        sql.push_str(" ORDER BY create_time DESC, id DESC LIMIT ?");
        params_vec.push(rusqlite::types::Value::Integer(limit * 4));

        let mut stmt = conn.prepare(&sql)?;
        let all = stmt
            .query_map(rusqlite::params_from_iter(params_vec), row_to_proposal)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(all
            .into_iter()
            .filter(|p| {
                if !can_view_proposal_conn(&conn, who, p) {
                    return false;
                }
                if can_decide_only {
                    return require_approval_authority_conn(&conn, who, p).is_ok();
                }
                true
            })
            .take(limit as usize)
            .collect())
    }

    /// Checks whether `who` may view a serialized `Proposal` snapshot from the `changes` feed,
    /// including group-manager and `policy.approve` visibility for multi-tenant reviewers.
    pub fn can_view_proposal_snapshot(&self, who: &Principal, snapshot: &Value) -> bool {
        if let Ok(prop) = serde_json::from_value::<Proposal>(snapshot.clone()) {
            let conn = self.conn();
            return can_view_proposal_conn(&conn, who, &prop);
        }
        can_view_proposal_snapshot(who, snapshot)
    }

    /// Counts pending proposals visible to `who` (powers the Console Review Inbox badge).
    pub fn count_pending_proposals(&self, who: &Principal) -> Result<i64> {
        let list = self.list_proposals(who, Some("pending"), 200)?;
        Ok(list.len() as i64)
    }

    /// Fetches a single proposal plus live current snapshots of any targeted existing records
    /// and its review comment thread.
    pub fn get_proposal_detail(&self, who: &Principal, raw_id: &str) -> Result<ProposalDetail> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);
        let conn = self.conn();
        let proposal = get_proposal_row(&conn, id)?;
        if !can_view_proposal_conn(&conn, who, &proposal) {
            return Err(Error::NotFound(format!("proposals/{id} not found")));
        }
        let comments = list_proposal_comments_conn(&conn, id)?;
        let mut snapshots = Map::new();
        for ch in &proposal.changes {
            let path = match ch {
                ProposalChange::RecordUpdate { path, .. }
                | ProposalChange::RecordDelete { path, .. }
                | ProposalChange::RecordUndelete { path, .. } => Some(path.as_str()),
                _ => None,
            };
            if let Some(p) = path {
                if let Ok((_, full_path)) = parse_record_path_parts(p) {
                    if let Ok(rec) = get_row_by_path(&conn, &full_path) {
                        snapshots.insert(p.to_string(), rec.to_json());
                    }
                }
            }
        }
        Ok(ProposalDetail {
            proposal,
            current_snapshots: snapshots,
            comments,
        })
    }

    /// Verifies that `who` has authority to approve `raw_id` and that the proposal is still pending.
    pub fn verify_can_approve_proposal(&self, who: &Principal, raw_id: &str) -> Result<Proposal> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);
        let conn = self.conn();
        let proposal = get_proposal_row(&conn, id)?;
        let _ = require_approval_authority_conn(&conn, who, &proposal)?;
        if proposal.status != "pending" {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is already {}",
                proposal.status
            )));
        }
        Ok(proposal)
    }

    /// Approves a pending proposal and applies all changes inside one atomic SQLite transaction.
    /// Hard-blocked for agent tokens and apps without explicit `proposals:decide` scope.
    pub fn approve_proposal(
        &self,
        who: &Principal,
        raw_id: &str,
        opts: ApproveProposalOptions,
    ) -> Result<(Proposal, Operation, Vec<AppliedChange>)> {
        let edited = opts.edits.is_some();
        self.approve_proposal_with_changes(who, raw_id, opts.edits, edited, opts.note, opts.force)
    }

    /// Approves a pending proposal using pre-resolved `changes_override` (e.g., after
    /// `recheck_on_approval` before-hooks have run and optionally mutated payloads).
    pub fn approve_proposal_with_changes(
        &self,
        who: &Principal,
        raw_id: &str,
        changes_override: Option<Vec<ProposalChange>>,
        edited_by_approver: bool,
        note: Option<String>,
        force: bool,
    ) -> Result<(Proposal, Operation, Vec<AppliedChange>)> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);

        // If this proposal applies a declarative Blueprint, validate authority and run
        // `apply_blueprint` before opening the approval transaction (since `apply_blueprint`
        // acquires its own Store locks). Strip raw credential tokens from the operation response
        // so proposing agents never gain minted credentials via `operations/{id}`.
        let mut preapplied_blueprint: Option<Value> = None;
        {
            let pre_check: Option<(String, Value, Option<crate::manifest::PlanOptions>)> = {
                let conn = self.conn();
                let proposal = get_proposal_row(&conn, id)?;
                let approver = require_approval_authority_conn(&conn, who, &proposal)?;
                if proposal.status != "pending" {
                    return Err(Error::FailedPrecondition(format!(
                        "proposals/{id} is already {}",
                        proposal.status
                    )));
                }
                let effective = match changes_override.as_ref() {
                    Some(ov) => {
                        let mut edited_prop = proposal.clone();
                        edited_prop.changes = ov.clone();
                        let _ = require_approval_authority_conn(&conn, who, &edited_prop)?;
                        ov
                    }
                    None => &proposal.changes,
                };
                if effective.len() == 1 {
                    if let ProposalChange::BlueprintApply { manifest, options } = &effective[0] {
                        Some((approver, manifest.clone(), options.clone()))
                    } else {
                        None
                    }
                } else if effective
                    .iter()
                    .any(|c| matches!(c, ProposalChange::BlueprintApply { .. }))
                {
                    return Err(Error::invalid(
                        "blueprint_apply must be submitted as a standalone single-change proposal",
                    ));
                } else {
                    None
                }
            };
            if let Some((approver, manifest_val, plan_opts)) = pre_check {
                let parsed = decode_manifest_value(&manifest_val)?;
                let mut opts = plan_opts.unwrap_or_default();
                if force {
                    opts.force_conflicts = true;
                }
                let applied_res = self.apply_blueprint(&parsed, &opts, &approver)?;
                let safe_creds: Vec<Value> = applied_res
                    .minted_credentials
                    .iter()
                    .map(|c| json!({ "kind": c.kind, "id": c.id, "path": c.path }))
                    .collect();
                preapplied_blueprint = Some(json!({
                    "blueprint": applied_res.blueprint,
                    "plan": applied_res.plan,
                    "minted_credentials": safe_creds,
                }));
            }
        }

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let proposal = get_proposal_row(&tx, id)?;
        let approver = require_approval_authority_conn(&tx, who, &proposal)?;
        if proposal.status != "pending" {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is already {}",
                proposal.status
            )));
        }

        let (changes_to_apply, edited) = match changes_override {
            Some(resolved_changes) => {
                if resolved_changes.is_empty() || resolved_changes.len() > MAX_CHANGES_PER_PROPOSAL
                {
                    return Err(Error::invalid(format!(
                        "edits must contain between 1 and {MAX_CHANGES_PER_PROPOSAL} changes"
                    )));
                }
                // Re-verify approval authority on edited changes so a non-superuser approver
                // cannot escalate inline edits into schema/blueprint/unauthorized changes.
                let mut edited_prop = proposal.clone();
                edited_prop.changes = resolved_changes.clone();
                let _ = require_approval_authority_conn(&tx, who, &edited_prop)?;
                if matches!(who, Principal::User { .. }) && edited_by_approver {
                    for ch in &resolved_changes {
                        match ch {
                            ProposalChange::RecordCreate { body, .. } => {
                                if let Some(o) = body.get("owner").and_then(Value::as_str) {
                                    if o != proposal.target_owner {
                                        return Err(Error::PermissionDenied(format!(
                                            "approver edits cannot change target owner from \"{}\" to \"{o}\"",
                                            proposal.target_owner
                                        )));
                                    }
                                }
                            }
                            ProposalChange::RecordUpdate { path, patch, .. } => {
                                if let Some(o) = patch.get("owner").and_then(Value::as_str) {
                                    if o != proposal.target_owner {
                                        return Err(Error::PermissionDenied(format!(
                                            "approver edits cannot change target owner from \"{}\" to \"{o}\"",
                                            proposal.target_owner
                                        )));
                                    }
                                }
                                if let Ok((_, full)) = parse_record_path_parts(path) {
                                    if let Ok(rec) = get_row_by_path(&tx, &full) {
                                        if rec.owner != proposal.target_owner {
                                            return Err(Error::PermissionDenied(format!(
                                                "approver edits cannot target record owned by \"{}\" (proposal target_owner is \"{}\")",
                                                rec.owner, proposal.target_owner
                                            )));
                                        }
                                    }
                                }
                            }
                            ProposalChange::RecordDelete { path, .. }
                            | ProposalChange::RecordUndelete { path, .. } => {
                                if let Ok((_, full)) = parse_record_path_parts(path) {
                                    if let Ok(rec) = get_row_by_path(&tx, &full) {
                                        if rec.owner != proposal.target_owner {
                                            return Err(Error::PermissionDenied(format!(
                                                "approver edits cannot target record owned by \"{}\" (proposal target_owner is \"{}\")",
                                                rec.owner, proposal.target_owner
                                            )));
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                (resolved_changes, edited_by_approver)
            }
            None => (proposal.changes.clone(), false),
        };
        let opts = ApproveProposalOptions {
            edits: None,
            note,
            force,
        };

        let mut created_paths: Vec<Option<String>> = vec![None; changes_to_apply.len()];
        let mut results_json: Vec<Value> = Vec::with_capacity(changes_to_apply.len());
        let mut applied: Vec<AppliedChange> = Vec::with_capacity(changes_to_apply.len());
        let mut undo_entries: Vec<ProposalUndoEntry> = Vec::new();
        let mut blobs_to_unlink: Vec<String> = Vec::new();
        let mut enqueued_outbox: Vec<crate::hooks::Invocation> = Vec::new();
        let mut deferred_op_completion = false;
        let single_action_proposal = changes_to_apply.len() == 1
            && matches!(changes_to_apply[0], ProposalChange::ActionInvoke { .. });
        let approver_actor = ActorContext::from_principal(who, false);
        let actor_str = proposal.proposed_by.as_str();
        let person_opt = Some(approver.as_str());

        for (idx, change) in changes_to_apply.iter().enumerate() {
            match change {
                ProposalChange::RecordCreate {
                    collection,
                    parent,
                    id: rec_id,
                    body,
                } => {
                    let resolved_parent = match parent.as_deref().filter(|s| !s.is_empty()) {
                        Some(p) => resolve_path_ref(p, &created_paths, idx)?,
                        None => String::new(),
                    };
                    let resolved_body = resolve_refs_in_value(body, &created_paths, idx)?;
                    let changed_fields: Vec<String> = resolved_body
                        .as_object()
                        .map(|o| o.keys().cloned().collect())
                        .unwrap_or_default();
                    let res = create_in_parent_on_tx(
                        &tx,
                        collection,
                        &resolved_parent,
                        rec_id.as_deref(),
                        resolved_body,
                        actor_str,
                        person_opt,
                    )?;
                    let outbox_ctx = crate::hooks::OutboxEventContext::from_actor(
                        approver_actor.clone(),
                        changed_fields,
                    );
                    enqueued_outbox.extend(crate::hooks::enqueue_after_hooks_on_tx(
                        &tx,
                        collection,
                        crate::hooks::HookEvent::AfterCreate,
                        &res,
                        None,
                        &outbox_ctx,
                    )?);
                    let created_path = res.path();
                    undo_entries.push(ProposalUndoEntry::DeleteCreated {
                        path: created_path.clone(),
                    });
                    created_paths[idx] = Some(created_path);
                    results_json.push(res.to_json());
                    applied.push(AppliedChange::Record {
                        op: "create",
                        resource: Box::new(res),
                    });
                }
                ProposalChange::RecordUpdate {
                    path,
                    patch,
                    base_etag,
                } => {
                    let (coll, full_path) = parse_record_path_parts(path)?;
                    let before_rec = get_row_by_path(&tx, &full_path).ok();
                    let before_snap = before_rec.as_ref().map(|r| r.to_json());
                    let resolved_patch = resolve_refs_in_value(patch, &created_paths, idx)?;
                    let changed_fields: Vec<String> = resolved_patch
                        .as_object()
                        .map(|o| o.keys().cloned().collect())
                        .unwrap_or_default();
                    let if_match = if opts.force { None } else { base_etag.as_deref() };
                    let res = update_by_path_on_tx(
                        &tx,
                        &full_path,
                        resolved_patch,
                        if_match,
                        actor_str,
                        person_opt,
                    )?;
                    if let Some(prev) = before_rec {
                        undo_entries.push(ProposalUndoEntry::RestoreRecord {
                            path: full_path.clone(),
                            prior_data: prev.data,
                            prior_owner: prev.owner,
                            prior_deleted: prev.delete_time.is_some(),
                        });
                    }
                    let outbox_ctx = crate::hooks::OutboxEventContext::from_actor(
                        approver_actor.clone(),
                        changed_fields,
                    );
                    enqueued_outbox.extend(crate::hooks::enqueue_after_hooks_on_tx(
                        &tx,
                        &coll,
                        crate::hooks::HookEvent::AfterUpdate,
                        &res,
                        before_snap.as_ref(),
                        &outbox_ctx,
                    )?);
                    results_json.push(res.to_json());
                    applied.push(AppliedChange::Record {
                        op: "update",
                        resource: Box::new(res),
                    });
                }
                ProposalChange::RecordDelete {
                    path,
                    base_etag,
                    force,
                } => {
                    let (coll, full_path) = parse_record_path_parts(path)?;
                    let before_snap = get_row_by_path(&tx, &full_path).ok().map(|r| r.to_json());
                    let if_match = if opts.force { None } else { base_etag.as_deref() };
                    let res = set_deleted_by_path_on_tx(
                        &tx, &full_path, if_match, actor_str, person_opt, true, *force,
                    )?;
                    undo_entries.push(ProposalUndoEntry::UndeleteRecord {
                        path: full_path.clone(),
                    });
                    let outbox_ctx = crate::hooks::OutboxEventContext::from_actor(
                        approver_actor.clone(),
                        Vec::new(),
                    );
                    enqueued_outbox.extend(crate::hooks::enqueue_after_hooks_on_tx(
                        &tx,
                        &coll,
                        crate::hooks::HookEvent::AfterDelete,
                        &res,
                        before_snap.as_ref(),
                        &outbox_ctx,
                    )?);
                    results_json.push(res.to_json());
                    applied.push(AppliedChange::Record {
                        op: "delete",
                        resource: Box::new(res),
                    });
                }
                ProposalChange::RecordUndelete { path, base_etag } => {
                    let (_, full_path) = parse_record_path_parts(path)?;
                    let if_match = if opts.force { None } else { base_etag.as_deref() };
                    let res = set_deleted_by_path_on_tx(
                        &tx, &full_path, if_match, actor_str, person_opt, false, false,
                    )?;
                    undo_entries.push(ProposalUndoEntry::DeleteUndeleted {
                        path: full_path.clone(),
                    });
                    results_json.push(res.to_json());
                    applied.push(AppliedChange::Record {
                        op: "create",
                        resource: Box::new(res),
                    });
                }
                ProposalChange::LinkCreate {
                    from_path,
                    relation,
                    to_path,
                } => {
                    let from = resolve_path_ref(from_path, &created_paths, idx)?;
                    let to = resolve_path_ref(to_path, &created_paths, idx)?;
                    link_on_tx(&tx, &from, relation, &to, actor_str)?;
                    undo_entries.push(ProposalUndoEntry::UnlinkCreated {
                        from_path: from.clone(),
                        relation: relation.clone(),
                        to_path: to.clone(),
                    });
                    results_json.push(json!({
                        "from_path": from,
                        "relation": relation,
                        "to_path": to,
                    }));
                    applied.push(AppliedChange::LinkOrBlob);
                }
                ProposalChange::LinkDelete {
                    from_path,
                    relation,
                    to_path,
                } => {
                    let from = resolve_path_ref(from_path, &created_paths, idx)?;
                    let to = resolve_path_ref(to_path, &created_paths, idx)?;
                    unlink_on_tx(&tx, &from, relation, &to)?;
                    undo_entries.push(ProposalUndoEntry::RelinkDeleted {
                        from_path: from.clone(),
                        relation: relation.clone(),
                        to_path: to.clone(),
                    });
                    results_json.push(json!({
                        "deleted": true,
                        "from_path": from,
                        "relation": relation,
                        "to_path": to,
                    }));
                    applied.push(AppliedChange::LinkOrBlob);
                }
                ProposalChange::SchemaCreate { spec } => {
                    let created_coll = register_collection_on_tx(&tx, spec, actor_str)?;
                    results_json.push(
                        serde_json::to_value(&created_coll)
                            .map_err(|e| Error::Internal(e.to_string()))?,
                    );
                    applied.push(AppliedChange::SchemaChanged);
                }
                ProposalChange::SchemaUpdate { name, patch } => {
                    let existing = collection_for_conn(&tx, name)?;
                    let merged = merge_schema_patch(&existing, patch)?;
                    let updated_coll = update_collection_on_tx(&tx, &merged)?;
                    results_json.push(
                        serde_json::to_value(&updated_coll)
                            .map_err(|e| Error::Internal(e.to_string()))?,
                    );
                    applied.push(AppliedChange::SchemaChanged);
                }
                ProposalChange::SchemaDelete { name, force } => {
                    delete_collection_on_tx(&tx, name, *force)?;
                    results_json.push(json!({ "deleted": true, "name": name }));
                    applied.push(AppliedChange::SchemaChanged);
                }
                ProposalChange::BlobDelete { path } => {
                    let blob_id = path.strip_prefix("blobs/").unwrap_or(path);
                    let (blob, unlink_sha) = Store::delete_blob_on_tx(&tx, blob_id)?;
                    if let Some(sha) = unlink_sha {
                        blobs_to_unlink.push(sha);
                    }
                    results_json.push(json!({ "deleted": true, "path": blob.path }));
                    applied.push(AppliedChange::LinkOrBlob);
                }
                ProposalChange::ActionInvoke {
                    action_id,
                    collection,
                    record_id,
                    input,
                } => {
                    let rec_snap = match (collection.as_deref(), record_id.as_deref()) {
                        (Some(c), Some(r)) => {
                            let full_path = if r.contains('/') {
                                r.to_string()
                            } else {
                                format!("{c}/{r}")
                            };
                            Some(get_row_by_path(&tx, &full_path)?.to_json())
                        }
                        _ => None,
                    };
                    let linked_op = if single_action_proposal {
                        deferred_op_completion = true;
                        Some(proposal.operation_id.as_str())
                    } else {
                        None
                    };
                    let inv = crate::hooks::enqueue_action_invocation_on_tx(
                        &tx,
                        action_id,
                        collection.as_deref(),
                        record_id.as_deref(),
                        rec_snap.as_ref(),
                        input,
                        &approver_actor,
                        linked_op,
                    )?;
                    results_json.push(json!({
                        "invocation": inv.path,
                        "status": inv.status.as_str(),
                    }));
                    enqueued_outbox.push(inv);
                    applied.push(AppliedChange::LinkOrBlob);
                }
                ProposalChange::BlueprintApply { .. } => {
                    let res = preapplied_blueprint.take().ok_or_else(|| {
                        Error::Internal("blueprint_apply result missing during approval".into())
                    })?;
                    results_json.push(res);
                    applied.push(AppliedChange::SchemaChanged);
                }
            }
        }

        let now = timefmt::now();
        let changes_json = serde_json::to_string(&changes_to_apply)
            .map_err(|e| Error::Internal(format!("can't serialize changes: {e}")))?;

        let op_row = crate::operations::get_operation_row(&tx, &proposal.operation_id)?;
        let unwrap_single = op_row
            .op
            .metadata
            .get("unwrap_single")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let response_val = if unwrap_single && results_json.len() == 1 {
            results_json.remove(0)
        } else {
            json!({ "results": results_json })
        };

        let undo_log_json = if undo_entries.is_empty() {
            None
        } else {
            Some(
                serde_json::to_string(&undo_entries)
                    .map_err(|e| Error::Internal(format!("can't serialize undo log: {e}")))?,
            )
        };

        tx.execute(
            "UPDATE proposals
             SET status = 'approved',
                 changes = ?2,
                 decided_by = ?3,
                 decision_note = ?4,
                 edited_by_approver = ?5,
                 undo_log_json = ?6,
                 update_time = ?7
             WHERE id = ?1",
            params![
                id,
                changes_json,
                approver,
                opts.note.as_deref().map(str::trim),
                if edited { 1 } else { 0 },
                undo_log_json,
                now
            ],
        )?;

        let op = if deferred_op_completion {
            crate::operations::get_operation_row(&tx, &proposal.operation_id)?.op
        } else {
            complete_operation_on_tx(
                &tx,
                &proposal.operation_id,
                Some(&response_val),
                None,
                &now,
            )?
        };
        let updated_prop = get_proposal_row(&tx, id)?;
        let rev = next_proposal_change_revision(&tx, id);
        append_proposal_change(&tx, &updated_prop, &approver, rev, "update", &now)?;
        enqueued_outbox.extend(crate::hooks::enqueue_proposal_hooks_on_tx(
            &tx,
            crate::hooks::HookEvent::AfterProposalDecide,
            &updated_prop,
            &approver_actor,
        )?);
        tx.commit()?;
        drop(conn);
        self.invalidate_group_cache();
        self.invalidate_policy_cache(None);
        self.notify_latest_change();
        self.notify_outbox_invocations(&enqueued_outbox);
        if applied
            .iter()
            .any(|a| matches!(a, AppliedChange::SchemaChanged))
        {
            self.notify_schema_changed();
        }

        for sha in blobs_to_unlink {
            self.remove_blob_file_if_unreferenced(&sha);
        }

        Ok((updated_prop, op, applied))
    }

    /// Rejects a pending or `needs_revision` proposal and completes its linked AEP-151 Operation with a `403` error.
    /// Hard-blocked for agent tokens and apps without explicit `proposals:decide` scope.
    pub fn reject_proposal(
        &self,
        who: &Principal,
        raw_id: &str,
        reason: Option<&str>,
    ) -> Result<(Proposal, Operation)> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let proposal = get_proposal_row(&tx, id)?;
        let decider = require_approval_authority_conn(&tx, who, &proposal)?;
        if proposal.status != "pending" && proposal.status != "needs_revision" {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is already {}",
                proposal.status
            )));
        }

        let now = timefmt::now();
        let clean_reason = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Rejected by reviewer");
        tx.execute(
            "UPDATE proposals
             SET status = 'rejected', decided_by = ?2, decision_note = ?3, update_time = ?4
             WHERE id = ?1",
            params![id, decider, clean_reason, now],
        )?;
        let err = problem_error(403, "Proposal rejected", clean_reason);
        let op = complete_operation_on_tx(&tx, &proposal.operation_id, None, Some(&err), &now)?;
        let updated_prop = get_proposal_row(&tx, id)?;
        let rev = next_proposal_change_revision(&tx, id);
        append_proposal_change(&tx, &updated_prop, &decider, rev, "update", &now)?;
        let decider_actor = ActorContext::from_principal(who, false);
        let proposal_outbox = crate::hooks::enqueue_proposal_hooks_on_tx(
            &tx,
            crate::hooks::HookEvent::AfterProposalDecide,
            &updated_prop,
            &decider_actor,
        )?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        if !proposal_outbox.is_empty() {
            self.notify_outbox_invocations(&proposal_outbox);
        }
        Ok((updated_prop, op))
    }

    /// Transitions a `pending` proposal to `needs_revision` with reviewer feedback, keeping
    /// the linked AEP-151 Operation open (`done: false`) and waking up SSE subscribers on both
    /// `proposals/{id}` and `operations/{id}`.
    pub fn request_proposal_changes(
        &self,
        who: &Principal,
        raw_id: &str,
        note: &str,
    ) -> Result<(Proposal, Operation)> {
        let clean_note = note.trim();
        if clean_note.is_empty() {
            return Err(Error::invalid(
                "requestChanges requires a non-empty `note` explaining what to revise",
            ));
        }
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let proposal = get_proposal_row(&tx, id)?;
        let reviewer = require_approval_authority_conn(&tx, who, &proposal)?;
        if proposal.status != "pending" && proposal.status != "needs_revision" {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is already {}",
                proposal.status
            )));
        }

        let now = timefmt::now();
        tx.execute(
            "UPDATE proposals
             SET status = 'needs_revision', decision_note = ?2, update_time = ?3
             WHERE id = ?1",
            params![id, clean_note, now],
        )?;
        insert_proposal_comment_on_tx(&tx, id, &reviewer, "request_changes", clean_note, &now)?;
        let op = update_operation_metadata_on_tx(
            &tx,
            &proposal.operation_id,
            &[
                ("status", json!("needs_revision")),
                ("revision_note", json!(clean_note)),
                ("reviewer", json!(reviewer)),
            ],
            &now,
        )?;
        let updated_prop = get_proposal_row(&tx, id)?;
        let rev = next_proposal_change_revision(&tx, id);
        append_proposal_change(&tx, &updated_prop, &reviewer, rev, "update", &now)?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        Ok((updated_prop, op))
    }

    /// Revises a `needs_revision` (or `pending`) proposal with updated changes, returning it
    /// to `pending` status for human re-review. Only the original proposer or a superuser may revise.
    pub fn revise_proposal(
        &self,
        who: &Principal,
        actor: &ActorContext,
        raw_id: &str,
        input: ReviseProposalInput,
    ) -> Result<(Proposal, Operation)> {
        if input.changes.is_empty() {
            return Err(Error::invalid("revised proposal must contain at least one change"));
        }
        if input.changes.len() > MAX_CHANGES_PER_PROPOSAL {
            return Err(Error::invalid(format!(
                "proposal supports at most {MAX_CHANGES_PER_PROPOSAL} changes"
            )));
        }
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);

        // Verify ownership and status before running policy checks.
        let existing = {
            let conn = self.conn();
            let p = get_proposal_row(&conn, id)?;
            let is_proposer = p.proposed_by == who.path() || p.proposed_by == actor.path;
            let is_su = matches!(who, Principal::Superuser { .. });
            if !is_proposer && !is_su {
                return Err(Error::PermissionDenied(format!(
                    "only the original proposer ({}) or a superuser can revise proposals/{id}",
                    p.proposed_by
                )));
            }
            if p.status != "needs_revision" && p.status != "pending" {
                return Err(Error::FailedPrecondition(format!(
                    "proposals/{id} is {} and cannot be revised",
                    p.status
                )));
            }
            p
        };

        let (normalized_changes, final_owner, _policy_reasons) =
            self.validate_and_normalize_proposal_changes(who, actor, input.changes)?;
        if final_owner != existing.target_owner {
            return Err(Error::invalid(format!(
                "revised proposal cannot change target owner from \"{}\" to \"{final_owner}\"",
                existing.target_owner
            )));
        }

        let new_title = input
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| existing.title.clone());
        let new_reason = input
            .reason
            .as_deref()
            .map(str::trim)
            .map(str::to_string)
            .unwrap_or_else(|| existing.reason.clone());
        let changes_json = serde_json::to_string(&normalized_changes)
            .map_err(|e| Error::Internal(format!("can't serialize revised changes: {e}")))?;

        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current = get_proposal_row(&tx, id)?;
        if current.status != "needs_revision" && current.status != "pending" {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is {} and cannot be revised",
                current.status
            )));
        }
        tx.execute(
            "UPDATE proposals
             SET status = 'pending',
                 title = ?2,
                 reason = ?3,
                 changes = ?4,
                 update_time = ?5
             WHERE id = ?1",
            params![id, new_title, new_reason, changes_json, now],
        )?;
        let comment_body = input
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Submitted revised proposal");
        insert_proposal_comment_on_tx(&tx, id, &actor.path, "revision", comment_body, &now)?;
        let op = update_operation_metadata_on_tx(
            &tx,
            &current.operation_id,
            &[
                ("status", json!("pending")),
                ("revision_note", Value::Null),
                ("title", json!(new_title)),
            ],
            &now,
        )?;
        let updated_prop = get_proposal_row(&tx, id)?;
        let rev = next_proposal_change_revision(&tx, id);
        append_proposal_change(&tx, &updated_prop, &actor.path, rev, "update", &now)?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        Ok((updated_prop, op))
    }

    /// Reverts all record and link mutations applied by an approved proposal inside one
    /// atomic SQLite transaction (1-click per-proposal Undo).
    pub fn undo_proposal(&self, who: &Principal, raw_id: &str) -> Result<(Proposal, UndoReport)> {
        let id = raw_id.strip_prefix("proposals/").unwrap_or(raw_id);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let proposal = get_proposal_row(&tx, id)?;
        let actor = require_approval_authority_conn(&tx, who, &proposal)?;
        if proposal.status != "approved" {
            return Err(Error::FailedPrecondition(format!(
                "only approved proposals can be undone (proposals/{id} is {})",
                proposal.status
            )));
        }
        if proposal.undone_time.is_some() {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} has already been undone"
            )));
        }
        let undo_raw: Option<String> = tx.query_row(
            "SELECT undo_log_json FROM proposals WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let entries: Vec<ProposalUndoEntry> = undo_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        if entries.is_empty() {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} has no reversible record or link changes"
            )));
        }

        let mut report = UndoReport {
            restored: 0,
            deleted: 0,
            records: Vec::new(),
        };
        let person_opt = Some(actor.as_str());

        for entry in entries.into_iter().rev() {
            match entry {
                ProposalUndoEntry::DeleteCreated { path }
                | ProposalUndoEntry::DeleteUndeleted { path } => {
                    if let Ok(cur) = get_row_by_path(&tx, &path) {
                        if cur.delete_time.is_none() {
                            let _ = set_deleted_by_path_on_tx(
                                &tx, &path, None, &actor, person_opt, true, false,
                            )?;
                            report.deleted += 1;
                            report.records.push(path);
                        }
                    }
                }
                ProposalUndoEntry::UndeleteRecord { path } => {
                    if let Ok(cur) = get_row_by_path(&tx, &path) {
                        if cur.delete_time.is_some() {
                            let _ = set_deleted_by_path_on_tx(
                                &tx, &path, None, &actor, person_opt, false, false,
                            )?;
                            report.restored += 1;
                            report.records.push(path);
                        }
                    }
                }
                ProposalUndoEntry::RestoreRecord {
                    path,
                    prior_data,
                    prior_owner,
                    prior_deleted,
                } => {
                    if let Ok(cur) = get_row_by_path(&tx, &path) {
                        if prior_deleted {
                            if cur.delete_time.is_none() {
                                let _ = set_deleted_by_path_on_tx(
                                    &tx, &path, None, &actor, person_opt, true, false,
                                )?;
                                report.deleted += 1;
                                report.records.push(path);
                            }
                        } else {
                            let mut changed = false;
                            if cur.delete_time.is_some() {
                                let _ = set_deleted_by_path_on_tx(
                                    &tx, &path, None, &actor, person_opt, false, false,
                                )?;
                                changed = true;
                            }
                            let mut patch = diff_merge_patch(&cur.data, &prior_data);
                            if cur.owner != prior_owner {
                                patch.insert("owner".into(), Value::String(prior_owner));
                            }
                            if !patch.is_empty() {
                                let _ = update_by_path_on_tx(
                                    &tx,
                                    &path,
                                    Value::Object(patch),
                                    None,
                                    &actor,
                                    person_opt,
                                )?;
                                changed = true;
                            }
                            if changed {
                                report.restored += 1;
                                report.records.push(path);
                            }
                        }
                    }
                }
                ProposalUndoEntry::UnlinkCreated {
                    from_path,
                    relation,
                    to_path,
                } => {
                    let _ = unlink_on_tx(&tx, &from_path, &relation, &to_path);
                }
                ProposalUndoEntry::RelinkDeleted {
                    from_path,
                    relation,
                    to_path,
                } => {
                    let _ = link_on_tx(&tx, &from_path, &relation, &to_path, &actor);
                }
            }
        }

        let now = timefmt::now();
        tx.execute(
            "UPDATE proposals
             SET undone_by = ?2, undone_time = ?3, update_time = ?3
             WHERE id = ?1",
            params![id, actor, now],
        )?;
        insert_proposal_comment_on_tx(
            &tx,
            id,
            &actor,
            "undo",
            &format!(
                "Undid proposal changes ({} restored, {} deleted)",
                report.restored, report.deleted
            ),
            &now,
        )?;
        let updated_prop = get_proposal_row(&tx, id)?;
        let rev = next_proposal_change_revision(&tx, id);
        append_proposal_change(&tx, &updated_prop, &actor, rev, "update", &now)?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        Ok((updated_prop, report))
    }
}

fn best_of_two(a: Decision, b: Decision) -> Decision {
    match (&a, &b) {
        (Decision::Allow, _) | (_, Decision::Allow) => Decision::Allow,
        (Decision::RequireProposal { .. }, _) => a,
        (_, Decision::RequireProposal { .. }) => b,
        _ => a,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{ClientKind, CollectionPolicy, VerbPolicy};
    use crate::schema::{Field, Kind};

    fn setup_store() -> (Store, Principal, Principal, Principal) {
        let store = Store::open_in_memory().unwrap();
        store
            .create_superuser_with_id(
                Some("alex"),
                "alex@example.com",
                Some("password123"),
                Some("Alex"),
                "setup",
            )
            .unwrap();
        store
            .create(
                "users",
                Some("sam"),
                json!({ "display_name": "Sam" }),
                "superusers/alex",
            )
            .unwrap();
        store
            .register_collection(
                &Collection {
                    name: "tasks".into(),
                    parent: None,
                    type_name: "task".into(),
                    id_prefix: "tk".into(),
                    description: "Tasks".into(),
                    fields: vec![
                        Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        },
                        Field::new("done", Kind::Bool),
                    ],
                    policy: Some(CollectionPolicy::agent_safe_default()),
                },
                "superusers/alex",
            )
            .unwrap();
        store
            .create_app_with_kind(
                Some("bot"),
                "Bot",
                vec!["tasks:propose".into(), "schema:propose".into()],
                ClientKind::Agent,
            )
            .unwrap();

        let admin = Principal::Superuser {
            id: "alex".into(),
            email: "alex@example.com".into(),
        };
        let member = Principal::User {
            id: "sam".into(),
            email: None,
        };
        let agent = Principal::App {
            id: "bot".into(),
            scopes: vec!["tasks:propose".into(), "schema:propose".into()],
            extensions: vec![],
            granted: vec![],
            user: None,
            cel_constraint: None,
        };
        (store, admin, member, agent)
    }

    #[test]
    fn multi_op_proposal_with_dollar_ref_applies_atomically_and_blocks_agent_approval() {
        let (store, admin, _member, agent) = setup_store();
        let actor = store.actor_context(&agent).unwrap();

        let (prop, op) = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Create parent and child tasks".into(),
                    reason: "Planned sprint".into(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![
                        ProposalChange::RecordCreate {
                            collection: "tasks".into(),
                            parent: None,
                            id: None,
                            body: json!({ "title": "Parent task", "done": false }),
                        },
                        ProposalChange::RecordCreate {
                            collection: "tasks".into(),
                            parent: None,
                            id: None,
                            body: json!({ "title": "Child task", "done": false }),
                        },
                        ProposalChange::LinkCreate {
                            from_path: "$ref:1".into(),
                            relation: "subtask_of".into(),
                            to_path: "$ref:0".into(),
                        },
                    ],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();

        assert_eq!(prop.status, "pending");
        assert!(!op.done);

        // Agent cannot approve its own proposal!
        let err = store
            .approve_proposal(&agent, &prop.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(err, Error::PermissionDenied(_)));

        // Admin approves and applies all 3 changes atomically.
        let (approved, done_op, applied) = store
            .approve_proposal(
                &admin,
                &prop.id,
                ApproveProposalOptions {
                    edits: None,
                    note: Some("Looks great".into()),
                    force: false,
                },
            )
            .unwrap();
        assert_eq!(approved.status, "approved");
        assert_eq!(approved.decided_by.as_deref(), Some("superusers/alex"));
        assert!(done_op.done);
        assert_eq!(applied.len(), 3);
        let results = done_op.response.unwrap()["results"].as_array().unwrap().clone();
        assert_eq!(results.len(), 3);
        let p0 = results[0]["path"].as_str().unwrap();
        let p1 = results[1]["path"].as_str().unwrap();
        let links = store.links(p1).unwrap();
        assert_eq!(links, vec![(p1.to_string(), "subtask_of".into(), p0.to_string())]);
    }

    #[test]
    fn base_etag_conflict_and_edit_before_approve_work() {
        let (store, admin, _member, agent) = setup_store();
        let rec = store
            .create("tasks", Some("tk-1"), json!({ "title": "Original" }), "people/alex")
            .unwrap();
        let actor = store.actor_context(&agent).unwrap();
        let (prop, _) = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Rename".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordUpdate {
                        path: rec.path(),
                        patch: json!({ "title": "Agent Title" }),
                        base_etag: None, // auto-captured!
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )
            .unwrap();

        // Concurrent human edit bumps revision -> stale base_etag -> 412 FailedPrecondition.
        store
            .update("tasks", "tk-1", json!({ "done": true }), None, "people/alex")
            .unwrap();
        let conflict = store
            .approve_proposal(&admin, &prop.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(conflict, Error::FailedPrecondition(_)));

        // Force + inline edit succeeds and marks edited_by_approver = true.
        let (approved, done_op, _) = store
            .approve_proposal(
                &admin,
                &prop.id,
                ApproveProposalOptions {
                    edits: Some(vec![ProposalChange::RecordUpdate {
                        path: rec.path(),
                        patch: json!({ "title": "Human Tweaked Title" }),
                        base_etag: None,
                    }]),
                    note: None,
                    force: true,
                },
            )
            .unwrap();
        assert!(approved.edited_by_approver);
        assert_eq!(done_op.response.unwrap()["title"], "Human Tweaked Title");
    }

    #[test]
    fn private_owner_authority_and_pending_cap_and_expiration_work() {
        let (store, admin, member, agent) = setup_store();
        // Private record owned by Sam (insert household record then set owner column directly
        // to test private-owner proposal approval authority).
        let sam_rec = store
            .create(
                "tasks",
                Some("tk-sam"),
                json!({ "title": "Sam secret" }),
                "people/sam",
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE records SET owner = 'users/sam' WHERE collection = 'tasks' AND id = 'tk-sam'",
                [],
            )
            .unwrap();
        // Agent acting on behalf of Sam proposes update to Sam's private record
        let agent_for_sam = Principal::App {
            id: "bot".into(),
            scopes: vec!["tasks:propose".into()],
            extensions: vec![],
            granted: vec![],
            user: Some(crate::auth::ActingUser {
                path: "users/sam".into(),
                is_superuser: false,
            }),
            cel_constraint: None,
        };
        let actor_sam = store.actor_context(&agent_for_sam).unwrap();
        let (prop, _) = store
            .create_proposal(
                &agent_for_sam,
                &actor_sam,
                CreateProposalInput {
                    title: "Update Sam task".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordDelete {
                        path: sam_rec.path(),
                        base_etag: None,
                        force: false,
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )
            .unwrap();
        // Admin CANNOT approve Sam's private record proposal!
        let err = store
            .approve_proposal(&admin, &prop.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(err, Error::PermissionDenied(_)));
        // Sam CAN approve it!
        let (ok_prop, _, _) = store
            .approve_proposal(&member, &prop.id, ApproveProposalOptions::default())
            .unwrap();
        assert_eq!(ok_prop.status, "approved");

        // Cap at 50 pending proposals per agent
        let actor = store.actor_context(&agent).unwrap();
        for i in 0..MAX_PENDING_PER_ACTOR {
            store
                .create_proposal(
                    &agent,
                    &actor,
                    CreateProposalInput {
                        title: format!("Item {i}"),
                        reason: String::new(),
                        policy_reason: String::new(),
                        derived_from: vec![],
                        changes: vec![ProposalChange::RecordCreate {
                            collection: "tasks".into(),
                            parent: None,
                            id: None,
                            body: json!({ "title": format!("Task {i}") }),
                        }],
                        approvers: Vec::new(),
                        unwrap_single: true,
                    },
                )
                .unwrap();
        }
        let capped = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Overflow".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: None,
                        body: json!({ "title": "Overflow" }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )
            .unwrap_err();
        assert!(matches!(capped, Error::ResourceExhausted(_)));

        // Force expire one proposal and confirm lazy sweep flips both proposal & operation.
        let list = store.list_proposals(&agent, Some("pending"), 5).unwrap();
        let victim = &list[0];
        store
            .conn()
            .execute(
                "UPDATE proposals SET expire_time = '2000-01-01T00:00:00Z' WHERE id = ?1",
                params![victim.id],
            )
            .unwrap();
        let swept_op = store.get_operation(&agent, &victim.operation_id).unwrap();
        assert!(swept_op.done);
        assert_eq!(swept_op.error.unwrap()["status"], 408);
        let swept_prop = store.get_proposal_detail(&agent, &victim.id).unwrap();
        assert_eq!(swept_prop.proposal.status, "expired");
    }

    #[test]
    fn mixed_owners_rejected_and_cancel_marks_proposal_cancelled() {
        let (store, _admin, _member, agent) = setup_store();
        let agent_for_sam = Principal::App {
            id: "bot".into(),
            scopes: vec!["tasks:propose".into()],
            extensions: vec![],
            granted: vec![],
            user: Some(crate::auth::ActingUser {
                path: "users/sam".into(),
                is_superuser: false,
            }),
            cel_constraint: None,
        };
        let actor_sam = store.actor_context(&agent_for_sam).unwrap();
        let mixed = store
            .create_proposal(
                &agent_for_sam,
                &actor_sam,
                CreateProposalInput {
                    title: "Mixed".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![
                        ProposalChange::RecordCreate {
                            collection: "tasks".into(),
                            parent: None,
                            id: None,
                            body: json!({ "title": "A", "owner": "household" }),
                        },
                        ProposalChange::RecordCreate {
                            collection: "tasks".into(),
                            parent: None,
                            id: None,
                            body: json!({ "title": "B", "owner": "users/sam" }),
                        },
                    ],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap_err();
        assert!(matches!(mixed, Error::InvalidArgument(_)));

        let actor = store.actor_context(&agent).unwrap();
        let (prop, op) = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Cancel me".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: None,
                        body: json!({ "title": "Soon cancelled" }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )
            .unwrap();
        let cancelled = store.cancel_operation(&agent, &op.id).unwrap();
        assert!(cancelled.done);
        assert_eq!(cancelled.error.unwrap()["status"], 499);
        let detail = store.get_proposal_detail(&agent, &prop.id).unwrap();
        assert_eq!(detail.proposal.status, "cancelled");
    }

    #[test]
    fn deny_rule_prevents_staging_a_proposal() {
        let (store, _admin, _member, agent) = setup_store();
        store
            .register_collection(
                &Collection {
                    name: "locked".into(),
                    parent: None,
                    type_name: "locked_item".into(),
                    id_prefix: "lk".into(),
                    description: "Locked".into(),
                    fields: vec![Field {
                        required: true,
                        ..Field::new("title", Kind::string())
                    }],
                    policy: Some(CollectionPolicy {
                        create: Some(VerbPolicy {
                            allow: Some("actor.role == \"admin\"".into()),
                            deny: None,
                            require_proposal: None,
                        }),
                        ..Default::default()
                    }),
                },
                "people/alex",
            )
            .unwrap();
        let actor = store.actor_context(&agent).unwrap();
        let denied = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Bypass".into(),
                    reason: String::new(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "locked".into(),
                        parent: None,
                        id: None,
                        body: json!({ "title": "Nope" }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: true,
                },
            )
            .unwrap_err();
        assert!(matches!(denied, Error::PermissionDenied(_)));
    }

    #[test]
    fn nested_proposal_with_dollar_ref_parent_and_cel_parent_policy() {
        let (store, admin, member, _) = setup_store();
        store
            .register_collections(
                &[
                    Collection {
                        name: "projects".into(),
                        parent: None,
                        type_name: "project".into(),
                        id_prefix: "pr".into(),
                        description: "Projects".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: None,
                    },
                    Collection {
                        name: "items".into(),
                        parent: Some("projects".into()),
                        type_name: "project_item".into(),
                        id_prefix: "it".into(),
                        description: "Items".into(),
                        fields: vec![Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        }],
                        policy: Some(CollectionPolicy {
                            update: Some(VerbPolicy {
                                allow: Some("parent.owner == actor.user || actor.role == \"admin\"".into()),
                                deny: None,
                                require_proposal: None,
                            }),
                            ..Default::default()
                        }),
                    },
                ],
                "users/alex",
            )
            .unwrap();

        let agent = Principal::App {
            id: "bot".into(),
            scopes: vec!["projects:propose".into(), "projects/*:propose".into()],
            extensions: vec![],
            granted: vec![],
            user: None,
            cel_constraint: None,
        };
        let actor = store.actor_context(&agent).unwrap();
        let (prop, _) = store
            .create_proposal(
                &agent,
                &actor,
                CreateProposalInput {
                    title: "Create project with nested item".into(),
                    reason: "Kickoff".into(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![
                        ProposalChange::RecordCreate {
                            collection: "projects".into(),
                            parent: None,
                            id: Some("p-new".into()),
                            body: json!({ "title": "Kitchen" }),
                        },
                        ProposalChange::RecordCreate {
                            collection: "projects/items".into(),
                            parent: Some("$ref:0".into()),
                            id: Some("it-1".into()),
                            body: json!({ "title": "Order tile" }),
                        },
                    ],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();

        let (approved, done_op, _) = store
            .approve_proposal(&admin, &prop.id, ApproveProposalOptions::default())
            .unwrap();
        assert_eq!(approved.status, "approved");
        let results = done_op.response.unwrap()["results"].as_array().unwrap().clone();
        assert_eq!(results[0]["path"], "projects/p-new");
        assert_eq!(results[1]["path"], "projects/p-new/items/it-1");
        assert_eq!(results[1]["parent"], "projects/p-new");

        // Verify CEL parent.owner rule evaluates against the parent record.
        let p_sam = store
            .create(
                "projects",
                Some("p-sam"),
                json!({ "title": "Sam proj", "owner": "users/sam" }),
                "users/sam",
            )
            .unwrap();
        let it_sam = store
            .create_in_parent(
                "projects/items",
                &p_sam.path(),
                Some("it-s"),
                json!({ "title": "Sam item", "owner": "household" }),
                "users/sam",
            )
            .unwrap();
        assert!(store
            .evaluate_record_policy(
                &member,
                None,
                "projects/items",
                "projects/items",
                &it_sam,
                crate::access::RecordVerb::Update,
                None,
            )
            .unwrap()
            .is_allow());
    }

    #[test]
    fn non_agent_app_with_proposals_decide_can_approve_and_reject_with_guardrails() {
        let (store, _admin, member, agent) = setup_store();

        // Agent tokens cannot be granted `proposals:decide`.
        let err = store
            .create_app_with_kind(
                Some("bad-agent"),
                "Bad Agent",
                vec!["proposals:decide".into()],
                ClientKind::Agent,
            )
            .unwrap_err();
        assert!(matches!(err, Error::InvalidArgument(_)), "got {err:?}");

        // Wildcard scopes never imply `proposals:read` or `proposals:decide`.
        assert!(!crate::auth::scope_is_covered_by(
            "proposals:read",
            &["*:write".into()]
        ));
        assert!(!crate::auth::scope_is_covered_by(
            "proposals:decide",
            &["*:write".into()]
        ));
        assert!(crate::auth::scope_is_covered_by(
            "proposals:read",
            &["proposals:decide".into()]
        ));

        // Register a non-agent bridge app (e.g. Slack bot) with `proposals:read,proposals:decide`.
        store
            .create_app_with_kind(
                Some("slack-bot"),
                "Slack Approvals",
                vec!["proposals:read".into(), "proposals:decide".into()],
                ClientKind::App,
            )
            .unwrap();
        let bridge_tok = store.issue_app_token("slack-bot").unwrap();
        let bridge = store.authenticate(&bridge_tok.token).unwrap();

        // Register a read-only proposals viewer app.
        store
            .create_app_with_kind(
                Some("notifier"),
                "Proposal Notifier",
                vec!["proposals:read".into()],
                ClientKind::App,
            )
            .unwrap();
        let viewer_tok = store.issue_app_token("notifier").unwrap();
        let viewer = store.authenticate(&viewer_tok.token).unwrap();

        // Agent creates two household proposals.
        let agent_actor = store.actor_context(&agent).unwrap();
        let cursor_before = store.latest_change().unwrap();
        let (p1, _) = store
            .create_proposal(
                &agent,
                &agent_actor,
                CreateProposalInput {
                    title: "Add task 1".into(),
                    reason: "Office chairs".into(),
                    policy_reason: "actor.is_agent".into(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: Some("tk-bridge-1".into()),
                        body: json!({ "title": "Office chairs", "done": false }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();
        let (p2, _) = store
            .create_proposal(
                &agent,
                &agent_actor,
                CreateProposalInput {
                    title: "Add task 2".into(),
                    reason: "Monitor".into(),
                    policy_reason: "actor.is_agent".into(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: Some("tk-bridge-2".into()),
                        body: json!({ "title": "Monitor", "done": false }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();

        // `proposals:read` app sees both proposals, but cannot approve/reject.
        let visible = store.list_proposals(&viewer, Some("pending"), 20).unwrap();
        assert_eq!(visible.len(), 2);
        let deny_viewer = store
            .approve_proposal(&viewer, &p1.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(deny_viewer, Error::PermissionDenied(_)));

        // Non-agent `proposals:decide` bridge approves p1 with Slack attribution note.
        let (approved, op1, _) = store
            .approve_proposal(
                &bridge,
                &p1.id,
                ApproveProposalOptions {
                    edits: None,
                    note: Some("Approved in Slack by @alex".into()),
                    force: false,
                },
            )
            .unwrap();
        assert_eq!(approved.status, "approved");
        assert_eq!(approved.decided_by.as_deref(), Some("apps/slack-bot"));
        assert_eq!(
            approved.decision_note.as_deref(),
            Some("Approved in Slack by @alex")
        );
        assert!(op1.done);
        assert_eq!(store.get("tasks", "tk-bridge-1").unwrap().data["title"], "Office chairs");

        // Non-agent `proposals:decide` bridge rejects p2.
        let (rejected, op2) = store
            .reject_proposal(&bridge, &p2.id, Some("Rejected in Slack by @alex"))
            .unwrap();
        assert_eq!(rejected.status, "rejected");
        assert_eq!(rejected.decided_by.as_deref(), Some("apps/slack-bot"));
        assert!(op2.done);

        // Even if an app holds `proposals:decide` + `tasks:propose`, it CANNOT self-approve!
        store
            .create_app_with_kind(
                Some("dual-app"),
                "Dual App",
                vec!["tasks:propose".into(), "proposals:decide".into()],
                ClientKind::App,
            )
            .unwrap();
        let dual_tok = store.issue_app_token("dual-app").unwrap();
        let dual = store.authenticate(&dual_tok.token).unwrap();
        let dual_actor = store.actor_context(&dual).unwrap();
        let (self_prop, _) = store
            .create_proposal(
                &dual,
                &dual_actor,
                CreateProposalInput {
                    title: "Self-proposed".into(),
                    reason: "Sneaky".into(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: Some("tk-self".into()),
                        body: json!({ "title": "Self", "done": false }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();
        let self_err = store
            .approve_proposal(&dual, &self_prop.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(self_err, Error::PermissionDenied(_)));

        // Private `users/sam` proposals stay hidden from and undecidable by `proposals:decide` apps.
        let member_actor = store.actor_context(&member).unwrap();
        let (priv_prop, _) = store
            .create_proposal(
                &member,
                &member_actor,
                CreateProposalInput {
                    title: "Sam private task".into(),
                    reason: "Private".into(),
                    policy_reason: String::new(),
                    derived_from: vec![],
                    changes: vec![ProposalChange::RecordCreate {
                        collection: "tasks".into(),
                        parent: None,
                        id: Some("tk-priv".into()),
                        body: json!({ "title": "Private", "done": false, "owner": "users/sam" }),
                    }],
                    approvers: Vec::new(),
                    unwrap_single: false,
                },
            )
            .unwrap();
        assert!(store.get_proposal_detail(&bridge, &priv_prop.id).is_err());
        let priv_err = store
            .approve_proposal(&bridge, &priv_prop.id, ApproveProposalOptions::default())
            .unwrap_err();
        assert!(matches!(priv_err, Error::PermissionDenied(_)));

        // Verify `proposals` change feed rows were appended for create, approve, and reject.
        let changes = store.changes_after(cursor_before, 100).unwrap();
        let prop_changes: Vec<_> = changes
            .iter()
            .filter(|c| c.collection == "proposals")
            .collect();
        assert!(
            prop_changes
                .iter()
                .any(|c| c.id == p1.id && c.snapshot["status"] == "pending"),
            "expected pending proposal change for p1"
        );
        assert!(
            prop_changes
                .iter()
                .any(|c| c.id == p1.id && c.snapshot["status"] == "approved"),
            "expected approved proposal change for p1"
        );
        assert!(
            prop_changes
                .iter()
                .any(|c| c.id == p2.id && c.snapshot["status"] == "rejected"),
            "expected rejected proposal change for p2"
        );
    }
}

//! AEP-151 Long-Running Operations (`operations/{id}`).
//!
//! When a mutating request evaluates to `Decision::RequireProposal`, Homestead
//! creates a pending `Proposal` linked to an AEP-151 `Operation` (`done: false`)
//! and returns `202 Accepted`. Once a human approves or rejects the proposal—or
//! the caller cancels it or it expires—the operation flips to `done: true` with
//! either `response` or RFC 9457 `error`, and appends a change event to
//! `changes` (`collection = "operations"`) so callers waiting on `/v1/changes`
//! wake up immediately.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::store::Store;
use crate::{timefmt, Error, Principal, Result};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS operations (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    actor       TEXT NOT NULL,
    done        INTEGER NOT NULL DEFAULT 0,
    metadata    TEXT NOT NULL DEFAULT '{}',
    response    TEXT,
    error       TEXT,
    proposal_id TEXT,
    create_time TEXT NOT NULL,
    update_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS operations_by_actor ON operations (actor, create_time DESC);
CREATE INDEX IF NOT EXISTS operations_by_proposal ON operations (proposal_id);
"#;

/// An AEP-151 Long-Running Operation resource.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Operation {
    /// Canonical AEP-122 path: `operations/{id}`.
    pub path: String,
    pub id: String,
    pub done: bool,
    pub metadata: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
}

/// Internal row including routing metadata used by `Store`.
#[derive(Debug, Clone)]
pub(crate) struct OperationRow {
    pub op: Operation,
    pub actor: String,
    pub proposal_id: Option<String>,
}

pub(crate) fn problem_error(status: u16, title: &str, detail: impl Into<String>) -> Value {
    json!({
        "type": "about:blank",
        "title": title,
        "status": status,
        "detail": detail.into(),
    })
}

pub(crate) fn insert_operation_on_tx(
    tx: &Connection,
    id: &str,
    kind: &str,
    actor: &str,
    metadata: &Value,
    proposal_id: Option<&str>,
    now: &str,
) -> Result<Operation> {
    let meta_str = serde_json::to_string(metadata)
        .map_err(|e| Error::Internal(format!("can't serialize operation metadata: {e}")))?;
    tx.execute(
        "INSERT INTO operations (id, kind, actor, done, metadata, response, error, proposal_id, create_time, update_time)
         VALUES (?1, ?2, ?3, 0, ?4, NULL, NULL, ?5, ?6, ?6)",
        params![id, kind, actor, meta_str, proposal_id, now],
    )?;
    let op = Operation {
        path: format!("operations/{id}"),
        id: id.to_string(),
        done: false,
        metadata: metadata.clone(),
        response: None,
        error: None,
    };
    append_operation_change(tx, &op, actor, 1, "create", now)?;
    Ok(op)
}

pub(crate) fn complete_operation_on_tx(
    tx: &Connection,
    id: &str,
    response: Option<&Value>,
    error: Option<&Value>,
    now: &str,
) -> Result<Operation> {
    let row = get_operation_row(tx, id)?;
    let mut meta = row.op.metadata.clone();
    if let Some(obj) = meta.as_object_mut() {
        obj.insert("update_time".into(), json!(now));
    }
    let meta_str = serde_json::to_string(&meta)
        .map_err(|e| Error::Internal(format!("can't serialize operation metadata: {e}")))?;
    let resp_str = response
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize operation response: {e}")))?;
    let err_str = error
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| Error::Internal(format!("can't serialize operation error: {e}")))?;

    tx.execute(
        "UPDATE operations
         SET done = 1, metadata = ?2, response = ?3, error = ?4, update_time = ?5
         WHERE id = ?1",
        params![id, meta_str, resp_str, err_str, now],
    )?;

    let op = Operation {
        path: format!("operations/{id}"),
        id: id.to_string(),
        done: true,
        metadata: meta,
        response: response.cloned(),
        error: error.cloned(),
    };
    append_operation_change(tx, &op, &row.actor, 2, "update", now)?;
    Ok(op)
}

/// Updates an in-progress (`done = 0`) operation's metadata and emits an `operations`
/// change event so SSE subscribers wake up immediately (e.g. when a reviewer requests
/// changes on a linked proposal or an agent submits a revision).
pub(crate) fn update_operation_metadata_on_tx(
    tx: &Connection,
    id: &str,
    patch: &[(&str, Value)],
    now: &str,
) -> Result<Operation> {
    let row = get_operation_row(tx, id)?;
    let mut meta = row.op.metadata.clone();
    if let Some(obj) = meta.as_object_mut() {
        for (k, v) in patch {
            if v.is_null() {
                obj.remove(*k);
            } else {
                obj.insert((*k).to_string(), v.clone());
            }
        }
        obj.insert("update_time".into(), json!(now));
    }
    let meta_str = serde_json::to_string(&meta)
        .map_err(|e| Error::Internal(format!("can't serialize operation metadata: {e}")))?;
    tx.execute(
        "UPDATE operations
         SET metadata = ?2, update_time = ?3
         WHERE id = ?1",
        params![id, meta_str, now],
    )?;
    let op = Operation {
        path: format!("operations/{id}"),
        id: id.to_string(),
        done: row.op.done,
        metadata: meta,
        response: row.op.response,
        error: row.op.error,
    };
    let next_rev: i64 = tx
        .query_row(
            "SELECT COALESCE(MAX(revision), 1) + 1 FROM changes WHERE collection = 'operations' AND id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap_or(2);
    append_operation_change(tx, &op, &row.actor, next_rev, "update", now)?;
    Ok(op)
}

pub(crate) fn append_operation_change(
    tx: &Connection,
    op: &Operation,
    actor: &str,
    revision: i64,
    change_op: &str,
    now: &str,
) -> Result<()> {
    let snap = serde_json::to_string(op)
        .map_err(|e| Error::Internal(format!("can't serialize operation snapshot: {e}")))?;
    tx.execute(
        "INSERT INTO changes (collection, parent, id, path, revision, op, actor, person, patch, snapshot, time)
         VALUES ('operations', '', ?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6, ?7)",
        params![op.id, op.path, revision, change_op, actor, snap, now],
    )?;
    Ok(())
}

pub(crate) fn get_operation_row(conn: &Connection, id: &str) -> Result<OperationRow> {
    conn.query_row(
        "SELECT id, actor, done, metadata, response, error, proposal_id
         FROM operations WHERE id = ?1",
        params![id],
        row_to_operation,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("operations/{id} not found")))
}

fn row_to_operation(r: &rusqlite::Row<'_>) -> rusqlite::Result<OperationRow> {
    let id: String = r.get(0)?;
    let actor: String = r.get(1)?;
    let done: i64 = r.get(2)?;
    let meta_s: String = r.get(3)?;
    let resp_s: Option<String> = r.get(4)?;
    let err_s: Option<String> = r.get(5)?;
    let proposal_id: Option<String> = r.get(6)?;
    let metadata = serde_json::from_str(&meta_s).unwrap_or_else(|_| json!({}));
    let response = resp_s.and_then(|s| serde_json::from_str(&s).ok());
    let error = err_s.and_then(|s| serde_json::from_str(&s).ok());
    Ok(OperationRow {
        op: Operation {
            path: format!("operations/{id}"),
            id,
            done: done != 0,
            metadata,
            response,
            error,
        },
        actor,
        proposal_id,
    })
}

fn can_view_operation(who: &Principal, op_actor: &str) -> bool {
    match who {
        Principal::Anonymous => false,
        Principal::Superuser { .. } => true,
        _ => who.path() == op_actor,
    }
}

impl Store {
    /// Lists AEP-151 operations visible to `who`.
    /// Superusers see all operations; users, apps, and agents see only their own.
    pub fn list_operations(
        &self,
        who: &Principal,
        done: Option<bool>,
        limit: i64,
    ) -> Result<Vec<Operation>> {
        let _ = self.sweep_expired_proposals();
        let limit = limit.clamp(1, 200);
        let conn = self.conn();
        let is_admin = matches!(who, Principal::Superuser { .. });

        let mut sql = String::from(
            "SELECT id, actor, done, metadata, response, error, proposal_id
             FROM operations WHERE 1=1",
        );
        let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();
        if !is_admin {
            sql.push_str(" AND actor = ?");
            params_vec.push(rusqlite::types::Value::Text(who.path()));
        }
        if let Some(d) = done {
            sql.push_str(" AND done = ?");
            params_vec.push(rusqlite::types::Value::Integer(if d { 1 } else { 0 }));
        }
        sql.push_str(" ORDER BY create_time DESC, id DESC LIMIT ?");
        params_vec.push(rusqlite::types::Value::Integer(limit));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params_vec), row_to_operation)?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().map(|r| r.op).collect())
    }

    /// Fetches a single AEP-151 operation by ID (or `operations/{id}`).
    /// Returns `404 NotFound` when the caller is neither an Admin nor the initiating actor.
    pub fn get_operation(&self, who: &Principal, raw_id: &str) -> Result<Operation> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("operations/").unwrap_or(raw_id);
        let conn = self.conn();
        let row = get_operation_row(&conn, id)?;
        if !can_view_operation(who, &row.actor) {
            return Err(Error::NotFound(format!("operations/{id} not found")));
        }
        Ok(row.op)
    }

    /// Cancels an in-progress operation (`done: false`).
    /// Only the initiating actor or an Admin may cancel; linked pending proposals
    /// are atomically marked `cancelled`.
    pub fn cancel_operation(&self, who: &Principal, raw_id: &str) -> Result<Operation> {
        let _ = self.sweep_expired_proposals();
        let id = raw_id.strip_prefix("operations/").unwrap_or(raw_id);
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row = get_operation_row(&tx, id)?;
        if !can_view_operation(who, &row.actor) {
            return Err(Error::NotFound(format!("operations/{id} not found")));
        }
        if row.op.done {
            return Err(Error::FailedPrecondition(format!(
                "operations/{id} is already done"
            )));
        }
        let now = timefmt::now();
        let mut proposal_outbox = Vec::new();
        if let Some(prop_id) = row.proposal_id.as_deref() {
            let changed = tx.execute(
                "UPDATE proposals
                 SET status = 'cancelled', decided_by = ?2, decision_note = 'Cancelled by caller', update_time = ?3
                 WHERE id = ?1 AND status IN ('pending', 'needs_revision')",
                params![prop_id, who.path(), now],
            )?;
            if changed > 0 {
                crate::proposals::append_proposal_change_by_id(
                    &tx,
                    prop_id,
                    &who.path(),
                    2,
                    "update",
                    &now,
                )?;
                if let Ok(cancelled_prop) = crate::proposals::get_proposal_row_conn(&tx, prop_id) {
                    let decider_actor = crate::policy::ActorContext::from_principal(who, false);
                    proposal_outbox.extend(crate::hooks::enqueue_proposal_hooks_on_tx(
                        &tx,
                        crate::hooks::HookEvent::AfterProposalDecide,
                        &cancelled_prop,
                        &decider_actor,
                    )?);
                }
            }
        }
        let err = problem_error(
            499,
            "Operation cancelled",
            format!("cancelled by {}", who.path()),
        );
        let updated = complete_operation_on_tx(&tx, id, None, Some(&err), &now)?;
        tx.commit()?;
        drop(conn);
        self.notify_latest_change();
        if !proposal_outbox.is_empty() {
            self.notify_outbox_invocations(&proposal_outbox);
        }
        Ok(updated)
    }
}

//! Proposals: changes an agent (or a member) suggests and an admin approves.
//!
//! Two kinds for now:
//! - `app_install`: a bundle to install or upgrade, with its permission
//!   preview.
//! - `record_changes`: creates, updates (merge patches) and deletes, with a
//!   dry run showing each record before and after.
//!
//! Applying and reverting happen in the hub, through the same checks as any
//! write. This module stores proposals and computes previews.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::store::Store;
use crate::{ids, merge, schema, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS proposals (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    title       TEXT NOT NULL,
    summary     TEXT NOT NULL,
    proposer    TEXT NOT NULL,
    state       TEXT NOT NULL,
    payload     TEXT NOT NULL,
    preview     TEXT NOT NULL,
    result      TEXT,
    reason      TEXT,
    decider     TEXT,
    create_time TEXT NOT NULL,
    decide_time TEXT
);
CREATE INDEX IF NOT EXISTS proposals_by_state ON proposals (state, create_time);
"#;

pub const MAX_CHANGES: usize = 500;

/// One record change in a `record_changes` proposal.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Change {
    Create {
        collection: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        body: Value,
    },
    Update {
        path: String,
        patch: Value,
    },
    Delete {
        path: String,
    },
}

impl Change {
    pub fn path(&self) -> String {
        match self {
            Change::Create { collection, id, .. } => {
                format!("{collection}/{}", id.as_deref().unwrap_or("(new)"))
            }
            Change::Update { path, .. } | Change::Delete { path } => path.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    pub path: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub summary: String,
    pub proposer: String,
    /// `open`, `applied`, `rejected`, `failed` or `reverted`.
    pub state: String,
    pub preview: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decider: Option<String>,
    pub create_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decide_time: Option<String>,
}

fn split(path: &str) -> Result<(&str, &str)> {
    path.split_once('/')
        .filter(|(_, id)| !id.contains('/'))
        .ok_or_else(|| Error::invalid(format!("\"{path}\" isn't a record path")))
}

/// The record as a patchable value: its fields plus `owner`.
pub fn editable(res: &crate::Resource) -> Value {
    let mut v = Value::Object(res.data.clone());
    v["owner"] = res.owner.clone().into();
    v
}

/// The merge patch that turns `from` into `to`.
pub fn diff(from: &Value, to: &Value) -> Value {
    match (from, to) {
        (Value::Object(a), Value::Object(b)) => {
            let mut out = Map::new();
            for (k, va) in a {
                match b.get(k) {
                    None => {
                        out.insert(k.clone(), Value::Null);
                    }
                    Some(vb) if vb != va => {
                        let d = if va.is_object() && vb.is_object() {
                            diff(va, vb)
                        } else {
                            vb.clone()
                        };
                        out.insert(k.clone(), d);
                    }
                    _ => {}
                }
            }
            for (k, vb) in b {
                if !a.contains_key(k) {
                    out.insert(k.clone(), vb.clone());
                }
            }
            Value::Object(out)
        }
        _ => to.clone(),
    }
}

impl Store {
    /// What each change would do, without doing it.
    pub fn dry_run(&self, changes: &[Change]) -> Result<Vec<Value>> {
        if changes.is_empty() || changes.len() > MAX_CHANGES {
            return Err(Error::invalid(format!(
                "a proposal needs 1-{MAX_CHANGES} changes"
            )));
        }
        let mut out = Vec::new();
        for c in changes {
            let preview = match c {
                Change::Create {
                    collection, body, ..
                } => {
                    let coll = self.collection(collection)?;
                    let mut data = body
                        .as_object()
                        .cloned()
                        .ok_or_else(|| Error::invalid("a create's body must be an object"))?;
                    let owner = data.remove("owner");
                    coll.validate(&mut data)?;
                    let mut after = Value::Object(data);
                    after["owner"] = owner.unwrap_or_else(|| "household".into());
                    json!({"op": "create", "path": c.path(), "after": after})
                }
                Change::Update { path, patch } => {
                    let (coll, id) = split(path)?;
                    let current = self.get(coll, id)?;
                    let before = editable(&current);
                    let mut after = before.clone();
                    merge::apply(&mut after, patch);
                    let mut data = after.as_object().cloned().unwrap_or_default();
                    let owner = data.remove("owner");
                    if let Some(Value::String(o)) = &owner {
                        schema::validate_owner(o)?;
                    }
                    self.collection(coll)?.validate(&mut data)?;
                    json!({"op": "update", "path": path, "before": before, "after": after})
                }
                Change::Delete { path } => {
                    let (coll, id) = split(path)?;
                    let current = self.get(coll, id)?;
                    json!({"op": "delete", "path": path, "before": editable(&current)})
                }
            };
            out.push(preview);
        }
        Ok(out)
    }

    pub fn create_proposal(
        &self,
        kind: &str,
        title: &str,
        summary: &str,
        proposer: &str,
        payload: &Value,
        preview: &Value,
    ) -> Result<Proposal> {
        if title.trim().is_empty() || title.len() > 200 {
            return Err(Error::invalid(
                "a proposal needs a title of up to 200 characters",
            ));
        }
        if summary.len() > 4000 {
            return Err(Error::invalid("a summary can be at most 4,000 characters"));
        }
        let id = ids::generate("pr");
        self.conn().execute(
            "INSERT INTO proposals (id, kind, title, summary, proposer, state, payload, preview, create_time)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, ?7, ?8)",
            params![id, kind, title.trim(), summary, proposer, payload.to_string(), preview.to_string(), timefmt::now()],
        )?;
        self.proposal(&id)
    }

    pub fn proposal(&self, id: &str) -> Result<Proposal> {
        self.conn()
            .query_row(
                "SELECT id, kind, title, summary, proposer, state, preview, result, reason, decider, create_time, decide_time
                 FROM proposals WHERE id = ?1",
                params![id],
                row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("proposals/{id} not found")))
    }

    pub fn proposal_payload(&self, id: &str) -> Result<Value> {
        let text: String = self
            .conn()
            .query_row(
                "SELECT payload FROM proposals WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("proposals/{id} not found")))?;
        serde_json::from_str(&text).map_err(|e| Error::Internal(e.to_string()))
    }

    pub fn proposals(&self, state: Option<&str>, proposer: Option<&str>) -> Result<Vec<Proposal>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, kind, title, summary, proposer, state, preview, result, reason, decider, create_time, decide_time
             FROM proposals WHERE (?1 IS NULL OR state = ?1) AND (?2 IS NULL OR proposer = ?2)
             ORDER BY create_time DESC, rowid DESC LIMIT 200",
        )?;
        let rows = stmt.query_map(params![state, proposer], row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Moves a proposal to a new state, from one of `from`.
    pub fn decide_proposal(
        &self,
        id: &str,
        from: &[&str],
        to: &str,
        decider: &str,
        result: Option<&Value>,
        reason: Option<&str>,
    ) -> Result<Proposal> {
        let current = self.proposal(id)?;
        if !from.contains(&current.state.as_str()) {
            return Err(Error::FailedPrecondition(format!(
                "proposals/{id} is {}; it can't become {to}",
                current.state
            )));
        }
        self.conn().execute(
            "UPDATE proposals SET state = ?2, decider = ?3, decide_time = ?4,
               result = COALESCE(?5, result), reason = COALESCE(?6, reason) WHERE id = ?1",
            params![
                id,
                to,
                decider,
                timefmt::now(),
                result.map(Value::to_string),
                reason
            ],
        )?;
        self.proposal(id)
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Proposal> {
    let id: String = r.get(0)?;
    let preview: String = r.get(6)?;
    let result: Option<String> = r.get(7)?;
    Ok(Proposal {
        path: format!("proposals/{id}"),
        id,
        kind: r.get(1)?,
        title: r.get(2)?,
        summary: r.get(3)?,
        proposer: r.get(4)?,
        state: r.get(5)?,
        preview: serde_json::from_str(&preview).unwrap_or(Value::Null),
        result: result.and_then(|s| serde_json::from_str(&s).ok()),
        reason: r.get(8)?,
        decider: r.get(9)?,
        create_time: r.get(10)?,
        decide_time: r.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_is_the_inverse_merge_patch() {
        let a = json!({"merchant": "Costco", "ext": {"x": {"a": 1}, "y": {"b": 2}}, "tax": 1});
        let b = json!({"merchant": "Costco Wholesale", "ext": {"x": {"a": 1, "c": 3}}});
        let mut a2 = a.clone();
        merge::apply(&mut a2, &diff(&a, &b));
        assert_eq!(a2, b);
    }

    #[test]
    fn dry_runs_show_before_and_after_and_catch_bad_changes() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["receipts"]);
        store
            .create(
                "receipts",
                Some("r1"),
                json!({"merchant": "Costco", "purchase_time": "2026-10-09T17:30:00Z", "total": {"amount": 1, "currency_code": "USD"}}),
                "a",
            )
            .unwrap();
        let preview = store
            .dry_run(&[
                Change::Update {
                    path: "receipts/r1".into(),
                    patch: json!({"merchant": "Costco Wholesale"}),
                },
                Change::Delete {
                    path: "receipts/r1".into(),
                },
            ])
            .unwrap();
        assert_eq!(preview[0]["before"]["merchant"], "Costco");
        assert_eq!(preview[0]["after"]["merchant"], "Costco Wholesale");
        assert!(store
            .dry_run(&[Change::Update {
                path: "receipts/r1".into(),
                patch: json!({"surprise": 1})
            }])
            .is_err());
        assert!(store
            .dry_run(&[Change::Delete {
                path: "receipts/nope".into()
            }])
            .is_err());
        let r = store.get("receipts", "r1").unwrap();
        assert_eq!(r.data["merchant"], "Costco", "dry runs change nothing");
    }
}

//! Proposals: changes an agent (or a member) suggests and an admin approves.
//!
//! Supported kinds:
//! - `app_install`: a bundle to install or upgrade, with its permission
//!   preview.
//! - `record_changes`: creates, updates (merge patches) and deletes, with a
//!   dry run showing each record before and after.
//! - `schema_migration`: a breaking app schema upgrade, with a structured diff
//!   and optional compatibility bindings so older devices keep working.
//! - `upsert_binding`: creates or updates an app collection binding, with a
//!   projection preview of existing records.
//!
//! Applying and reverting happen in the hub, through the same checks as any
//! write. This module stores proposals and computes previews.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::store::{ListParams, Store};
use crate::{bindings, ids, merge, schema, timefmt, Error, Result};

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

/// Payload for a `schema_migration` proposal (Tier 2 breaking schema evolution).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SchemaMigrationPayload {
    pub app_id: String,
    #[serde(default)]
    pub from_version: u32,
    pub schema_version: u32,
    #[serde(default)]
    pub collections: Vec<schema::Collection>,
    #[serde(default)]
    pub changes: Vec<bindings::SchemaChange>,
    #[serde(default)]
    pub bindings: Vec<bindings::NewBinding>,
    #[serde(default)]
    pub collection_resolutions: HashMap<String, bindings::CollectionResolution>,
}

/// Payload for an `upsert_binding` proposal (also used by agent meshing tools).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UpsertBindingPayload {
    pub binding: bindings::NewBinding,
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

    /// Finds an already-open `schema_migration` proposal for `(app_id, schema_version)`
    /// so repeated `:syncSchema` calls reuse it instead of creating duplicates.
    pub fn open_schema_migration_proposal(
        &self,
        app_id: &str,
        schema_version: u32,
    ) -> Result<Option<Proposal>> {
        let rows: Vec<(String, String)> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(
                "SELECT id, payload FROM proposals
                 WHERE kind = 'schema_migration' AND state = 'open'
                 ORDER BY create_time DESC, rowid DESC",
            )?;
            let mapped = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            mapped.collect::<std::result::Result<_, _>>()?
        };
        for (id, raw_payload) in rows {
            if let Ok(payload) = serde_json::from_str::<SchemaMigrationPayload>(&raw_payload) {
                if payload.app_id == app_id && payload.schema_version == schema_version {
                    return Ok(Some(self.proposal(&id)?));
                }
            }
        }
        Ok(None)
    }

    /// Validates a `SchemaMigrationPayload` and produces a human-readable preview.
    pub fn preview_schema_migration(&self, payload: &SchemaMigrationPayload) -> Result<Value> {
        ids::validate(&payload.app_id)?;
        if payload.schema_version < 1 {
            return Err(Error::invalid("schema_version must be at least 1"));
        }
        let mut seen = std::collections::HashSet::with_capacity(payload.collections.len());
        let mut normalized = Vec::with_capacity(payload.collections.len());
        for coll in &payload.collections {
            let spec = schema::normalize_collection_spec(coll)?;
            if !seen.insert(spec.name.clone()) {
                return Err(Error::invalid(format!(
                    "collection \"{}\" is declared more than once",
                    spec.name
                )));
            }
            normalized.push(spec);
        }
        for nb in &payload.bindings {
            if nb.app_id != payload.app_id {
                return Err(Error::invalid(format!(
                    "binding app_id \"{}\" does not match \"{}\"",
                    nb.app_id, payload.app_id
                )));
            }
            self.validate_new_binding(nb)?;
        }

        let changes = if payload.changes.is_empty() {
            let old_schema = if payload.from_version > 0 {
                self.app_schema(&payload.app_id, Some(payload.from_version))?
            } else {
                self.app_schema(&payload.app_id, None)?
            };
            let old_colls = old_schema
                .as_ref()
                .map(|s| s.collections.as_slice())
                .unwrap_or(&[]);
            let household = self.collections()?;
            bindings::classify_schema_diff(old_colls, &normalized, &household).changes
        } else {
            payload.changes.clone()
        };

        let tier = if changes
            .iter()
            .any(|c| c.tier == bindings::EvolutionTier::Breaking)
        {
            bindings::EvolutionTier::Breaking
        } else if changes
            .iter()
            .any(|c| c.tier == bindings::EvolutionTier::Additive)
        {
            bindings::EvolutionTier::Additive
        } else {
            bindings::EvolutionTier::Unchanged
        };
        let diff_summary: Vec<String> = changes.iter().map(|c| c.summary.clone()).collect();

        Ok(json!({
            "app": format!("apps/{}", payload.app_id),
            "app_id": payload.app_id,
            "from_version": payload.from_version,
            "schema_version": payload.schema_version,
            "tier": tier,
            "changes": changes,
            "diff_summary": diff_summary,
            "collections": normalized,
            "bindings": payload.bindings,
        }))
    }

    /// Validates a `NewBinding` and produces a dry-run projection preview of
    /// up to `sample_limit` existing records from its `target_collection`,
    /// scoped to `owners` when provided (`None` means all owners).
    pub fn preview_upsert_binding(
        &self,
        nb: &bindings::NewBinding,
        sample_limit: usize,
        owners: Option<&[String]>,
    ) -> Result<Value> {
        self.validate_new_binding(nb)?;
        let replaces =
            self.resolve_binding(&nb.app_id, &nb.app_collection, Some(nb.schema_version))?;
        let samples = self.sample_upsert_binding_projections(nb, sample_limit, owners)?;

        Ok(json!({
            "binding": nb,
            "target_collection": nb.target_collection,
            "replaces_binding": replaces,
            "sample_projections": samples,
        }))
    }

    /// Produces up to `sample_limit` live projected records for a `NewBinding`,
    /// strictly restricted to `owners` (`None` means all owners; `Some(&[])`
    /// returns no records).
    pub fn sample_upsert_binding_projections(
        &self,
        nb: &bindings::NewBinding,
        sample_limit: usize,
        owners: Option<&[String]>,
    ) -> Result<Vec<Value>> {
        if sample_limit == 0 {
            return Ok(Vec::new());
        }
        let synthetic = bindings::Binding {
            id: "preview".into(),
            path: "bindings/preview".into(),
            app_id: nb.app_id.clone(),
            app_collection: nb.app_collection.clone(),
            schema_version: nb.schema_version,
            target_collection: nb.target_collection.clone(),
            filter: nb
                .filter
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            defaults: nb.defaults.clone(),
            field_map: nb.field_map.clone(),
            create_time: String::new(),
            update_time: String::new(),
        };
        let app_ns = bindings::sanitize_namespace(&nb.app_id);
        let app_coll_schema = self
            .app_schema(&nb.app_id, Some(nb.schema_version))?
            .and_then(|s| {
                s.collections
                    .into_iter()
                    .find(|c| c.name == nb.app_collection)
            });

        let list = self.list(
            &nb.target_collection,
            &ListParams {
                filter: synthetic.filter.clone(),
                max_page_size: Some(sample_limit.min(50) as i64),
                owners: owners.map(|o| o.to_vec()),
                ..Default::default()
            },
        )?;
        let mut samples = Vec::with_capacity(list.results.len());
        for rec in list.results {
            let source_path = rec.path();
            let projected =
                bindings::project_record(&synthetic, &app_ns, rec, app_coll_schema.as_ref());
            samples.push(json!({
                "source_path": source_path,
                "projected": projected.to_json(),
            }));
        }
        Ok(samples)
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

    #[test]
    fn preview_upsert_binding_respects_owners_and_sample_limit() {
        let store = Store::open_in_memory().unwrap();
        schema::test_schemas::register(&store, &["tasks"]);
        for (id, title) in [
            ("t1", "Household chore"),
            ("t2", "Maya private task"),
            ("t3", "Bob private task"),
        ] {
            store
                .create(
                    "tasks",
                    Some(id),
                    json!({"title": title, "done": false, "list": "Chores"}),
                    "a",
                )
                .unwrap();
        }
        store
            .conn()
            .execute(
                "UPDATE records SET owner = 'people/maya' WHERE collection = 'tasks' AND id = 't2'",
                [],
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE records SET owner = 'people/bob' WHERE collection = 'tasks' AND id = 't3'",
                [],
            )
            .unwrap();

        let nb = bindings::NewBinding {
            app_id: "chores".into(),
            app_collection: "chores".into(),
            schema_version: 1,
            target_collection: "tasks".into(),
            filter: None,
            defaults: serde_json::Map::new(),
            field_map: [
                ("label".into(), "title".into()),
                ("completed".into(), "done".into()),
            ]
            .into_iter()
            .collect(),
        };

        // sample_limit = 0 returns empty samples while still validating metadata.
        let meta = store.preview_upsert_binding(&nb, 0, None).unwrap();
        assert_eq!(meta["sample_projections"].as_array().unwrap().len(), 0);

        // Empty owners slice returns zero samples.
        let empty = store
            .sample_upsert_binding_projections(&nb, 5, Some(&[]))
            .unwrap();
        assert!(empty.is_empty());

        // Household-only owners excludes Maya and Bob.
        let house_owners = vec!["household".to_string()];
        let house = store
            .sample_upsert_binding_projections(&nb, 5, Some(&house_owners))
            .unwrap();
        let house_paths: Vec<&str> = house
            .iter()
            .map(|s| s["source_path"].as_str().unwrap())
            .collect();
        assert_eq!(house_paths, vec!["tasks/t1"]);

        // Household + Maya includes t1 and t2, never t3.
        let maya_owners = vec!["household".to_string(), "people/maya".to_string()];
        let maya = store
            .sample_upsert_binding_projections(&nb, 5, Some(&maya_owners))
            .unwrap();
        let maya_paths: Vec<&str> = maya
            .iter()
            .map(|s| s["source_path"].as_str().unwrap())
            .collect();
        assert_eq!(maya_paths.len(), 2);
        assert!(maya_paths.contains(&"tasks/t1"));
        assert!(maya_paths.contains(&"tasks/t2"));
        assert!(!maya_paths.contains(&"tasks/t3"));

        // `None` owners (admin) sees all 3 records.
        let all = store
            .sample_upsert_binding_projections(&nb, 5, None)
            .unwrap();
        assert_eq!(all.len(), 3);
    }
}

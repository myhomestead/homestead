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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<crate::access::AccessPolicy>,
}

/// Payload for an `upsert_binding` proposal (also used by agent meshing tools).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UpsertBindingPayload {
    pub binding: bindings::NewBinding,
}

/// One atomic operation inside a unified Proposal (`ops: Vec<ProposalOp>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ProposalOp {
    /// Creates or evolves a household collection schema with optional lazy
    /// bidirectional lenses and/or additive-only JS transforms.
    AlterCollection {
        collection: String,
        spec: schema::Collection,
        #[serde(default)]
        lenses: Vec<crate::lenses::LensStep>,
    },
    /// Creates, updates, or soft-deletes a single record.
    MutateRecord { change: Change },
    /// Creates or updates an `app_collection_bindings` row.
    UpsertBinding { binding: bindings::NewBinding },
    /// Records a new `app_schemas` version and compatibility bindings (Tier 2 `:syncSchema`).
    SyncAppSchema {
        #[serde(flatten)]
        payload: SchemaMigrationPayload,
    },
    /// Installs or upgrades a bundled web app.
    InstallApp {
        files: std::collections::BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sandbox_preview_url: Option<String>,
    },
    /// Installs or upgrades a one-way Source plugin bundle.
    InstallSource {
        files: std::collections::BTreeMap<String, String>,
    },
}

/// Cross-app impact warning computed when an `AlterCollection` op removes,
/// renames, or re-types a field referenced by another app's binding.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BlastRadiusWarning {
    pub app_id: String,
    pub binding_id: String,
    pub app_collection: String,
    pub schema_version: u32,
    pub field: String,
    pub reason: String,
}

/// Undo metadata returned when `AlterCollection` is applied.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlterCollectionResult {
    pub collection: String,
    pub from_version: u32,
    pub to_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_spec: Option<schema::Collection>,
    #[serde(default)]
    pub created_collection: bool,
    #[serde(default)]
    pub lenses: Vec<crate::lenses::StoredLens>,
    #[serde(default)]
    pub records_validated: usize,
    #[serde(default)]
    pub records_backfilled: usize,
    #[serde(default)]
    pub blast_radius: Vec<BlastRadiusWarning>,
}

/// Derives a display/filter `kind` from a unified `ops` list.
pub fn derive_proposal_kind(ops: &[ProposalOp]) -> &'static str {
    if ops.is_empty() {
        return "composite";
    }
    let all_install = ops.iter().all(|o| matches!(o, ProposalOp::InstallApp { .. }));
    if all_install {
        return "app_install";
    }
    let all_source_install = ops
        .iter()
        .all(|o| matches!(o, ProposalOp::InstallSource { .. }));
    if all_source_install {
        return "source_install";
    }
    let all_records = ops
        .iter()
        .all(|o| matches!(o, ProposalOp::MutateRecord { .. }));
    if all_records {
        return "record_changes";
    }
    let all_bindings = ops
        .iter()
        .all(|o| matches!(o, ProposalOp::UpsertBinding { .. }));
    if all_bindings && ops.len() == 1 {
        return "upsert_binding";
    }
    let all_schema = ops.iter().all(|o| {
        matches!(
            o,
            ProposalOp::AlterCollection { .. } | ProposalOp::SyncAppSchema { .. }
        )
    });
    if all_schema {
        return "schema_migration";
    }
    "composite"
}

/// Parses a `POST /v1/proposals` (or `PATCH /v1/proposals/{id}`) body into
/// `(derived_kind, ops)`, accepting both `{ "ops": [...] }` and the 4 legacy
/// `kind`-based payload shapes.
pub fn normalize_proposal_ops(body: &Value) -> Result<(String, Vec<ProposalOp>)> {
    if let Some(ops_val) = body.get("ops") {
        let ops: Vec<ProposalOp> = serde_json::from_value(ops_val.clone())
            .map_err(|e| Error::invalid(format!("ops aren't valid: {e}")))?;
        if ops.is_empty() {
            return Err(Error::invalid("a proposal needs at least one op"));
        }
        let kind = derive_proposal_kind(&ops).to_string();
        return Ok((kind, ops));
    }

    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "app_install" => {
            let files: std::collections::BTreeMap<String, String> = serde_json::from_value(
                body.get("files").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| Error::invalid(format!("files aren't valid: {e}")))?;
            let sandbox_preview_url = body
                .get("sandbox_preview_url")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| {
                    !u.is_empty()
                        && u.len() <= 2048
                        && (u.starts_with("http://") || u.starts_with("https://"))
                        && u.contains("--sb")
                        && u.contains(".apps.")
                })
                .map(str::to_string);
            Ok((
                "app_install".into(),
                vec![ProposalOp::InstallApp {
                    files,
                    sandbox_preview_url,
                }],
            ))
        }
        "source_install" => {
            let files: std::collections::BTreeMap<String, String> = serde_json::from_value(
                body.get("files").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| Error::invalid(format!("files aren't valid: {e}")))?;
            Ok(("source_install".into(), vec![ProposalOp::InstallSource { files }]))
        }
        "record_changes" => {
            let changes: Vec<Change> = serde_json::from_value(
                body.get("changes").cloned().unwrap_or(Value::Null),
            )
            .map_err(|e| Error::invalid(format!("changes aren't valid: {e}")))?;
            if changes.is_empty() || changes.len() > MAX_CHANGES {
                return Err(Error::invalid(format!(
                    "a proposal needs 1-{MAX_CHANGES} changes"
                )));
            }
            Ok((
                "record_changes".into(),
                changes
                    .into_iter()
                    .map(|change| ProposalOp::MutateRecord { change })
                    .collect(),
            ))
        }
        "schema_migration" => {
            let payload: SchemaMigrationPayload = serde_json::from_value(body.clone())
                .map_err(|e| Error::invalid(format!("schema_migration payload isn't valid: {e}")))?;
            Ok((
                "schema_migration".into(),
                vec![ProposalOp::SyncAppSchema { payload }],
            ))
        }
        "upsert_binding" => {
            let raw = match body.get("binding") {
                Some(v) if !v.is_null() => v.clone(),
                _ => body.clone(),
            };
            let binding: bindings::NewBinding = serde_json::from_value(raw)
                .map_err(|e| Error::invalid(format!("binding payload isn't valid: {e}")))?;
            Ok((
                "upsert_binding".into(),
                vec![ProposalOp::UpsertBinding { binding }],
            ))
        }
        _ => Err(Error::invalid(
            "provide `ops` or `kind` (app_install, record_changes, schema_migration, upsert_binding)",
        )),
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

    /// Updates an `open` proposal's kind, title, summary, payload, and preview
    /// (used by `PATCH /v1/proposals/{id}` to amend native `:syncSchema` or agent proposals).
    pub fn amend_proposal(
        &self,
        id: &str,
        kind: &str,
        title: &str,
        summary: &str,
        payload: &Value,
        preview: &Value,
    ) -> Result<Proposal> {
        let current = self.proposal(id)?;
        if current.state != "open" {
            return Err(Error::FailedPrecondition(format!(
                "only open proposals can be amended; proposals/{id} is {}",
                current.state
            )));
        }
        if title.trim().is_empty() || title.len() > 200 {
            return Err(Error::invalid(
                "a proposal needs a title of up to 200 characters",
            ));
        }
        if summary.len() > 4000 {
            return Err(Error::invalid("a summary can be at most 4,000 characters"));
        }
        self.conn().execute(
            "UPDATE proposals SET kind = ?2, title = ?3, summary = ?4, payload = ?5, preview = ?6
             WHERE id = ?1 AND state = 'open'",
            params![
                id,
                kind,
                title.trim(),
                summary,
                payload.to_string(),
                preview.to_string()
            ],
        )?;
        self.proposal(id)
    }

    /// Records an already-applied proposal in the ledger (e.g. Tier 1 additive
    /// auto-evolution with `decider = "system:auto_evolve"`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_applied_proposal(
        &self,
        kind: &str,
        title: &str,
        summary: &str,
        proposer: &str,
        decider: &str,
        payload: &Value,
        preview: &Value,
        result: &Value,
    ) -> Result<Proposal> {
        let id = ids::generate("pr");
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO proposals (id, kind, title, summary, proposer, state, payload, preview, result, decider, create_time, decide_time)
             VALUES (?1, ?2, ?3, ?4, ?5, 'applied', ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                id,
                kind,
                title.trim(),
                summary,
                proposer,
                payload.to_string(),
                preview.to_string(),
                result.to_string(),
                decider,
                now
            ],
        )?;
        self.proposal(&id)
    }

    /// Computes cross-app blast-radius warnings for an `AlterCollection` schema diff
    /// by scanning all `app_collection_bindings` targeting `collection`.
    pub fn blast_radius_for_collection(
        &self,
        collection: &str,
        changes: &[bindings::SchemaChange],
    ) -> Result<Vec<BlastRadiusWarning>> {
        let conn = self.conn();
        blast_radius_for_collection_conn(&conn, collection, changes)
    }

    /// Runs `AlterCollection` inside a SQLite `SAVEPOINT` and rolls back,
    /// validating every active record against the new schema + lenses/JS
    /// transforms and returning a structured preview with zero DB mutation.
    pub fn preview_alter_collection(
        &self,
        collection: &str,
        spec: &schema::Collection,
        lenses: &[crate::lenses::LensStep],
        actor: &str,
        js_eval: Option<crate::lenses::JsComputeFn<'_>>,
    ) -> Result<Value> {
        let conn = self.conn();
        conn.execute_batch("SAVEPOINT alter_collection_preview;")?;
        let res = apply_alter_collection_conn(
            &conn,
            collection,
            spec,
            lenses,
            None,
            actor,
            js_eval,
        );
        let _ = conn.execute_batch(
            "ROLLBACK TO SAVEPOINT alter_collection_preview; RELEASE SAVEPOINT alter_collection_preview;",
        );
        let (applied, diff) = res?;
        let diff_summary: Vec<String> = diff.changes.iter().map(|c| c.summary.clone()).collect();
        Ok(json!({
            "op": "alter_collection",
            "collection": applied.collection,
            "from_version": applied.from_version,
            "to_version": applied.to_version,
            "created_collection": applied.created_collection,
            "tier": diff.tier,
            "changes": diff.changes,
            "diff_summary": diff_summary,
            "lenses": lenses,
            "records_validated": applied.records_validated,
            "records_backfilled": applied.records_backfilled,
            "blast_radius": applied.blast_radius,
            "sample_diffs": [],
        }))
    }

    /// Transactionally applies an `AlterCollection` op: updates `collections`
    /// and `schema_version`, records `collection_lenses` + `proposal_collections`,
    /// validates every active record against the new schema, and runs opt-in
    /// lightweight backfill for `JsAdditive { backfill: true }`.
    pub fn apply_alter_collection(
        &self,
        collection: &str,
        spec: &schema::Collection,
        lenses: &[crate::lenses::LensStep],
        proposal_id: Option<&str>,
        actor: &str,
        js_eval: Option<crate::lenses::JsComputeFn<'_>>,
    ) -> Result<AlterCollectionResult> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let (applied, _diff) = apply_alter_collection_conn(
            &tx,
            collection,
            spec,
            lenses,
            proposal_id,
            actor,
            js_eval,
        )?;
        tx.commit()?;
        Ok(applied)
    }

    /// Transactionally reverts an applied `AlterCollection` op:
    /// - Enforces strict stack order (`collections.schema_version == to_version`).
    /// - Restores `collections` to `before_spec` (`from_version`) and deletes the lens step.
    /// - Untouched rows at `<= from_version` require 0 writes; any rows created/edited
    ///   at `to_version` after the migration are projected backward through the reverse
    ///   lenses (preserving post-migration edits!), and backfilled `js_additive`
    ///   `target_fields` are stripped cleanly without touching source fields.
    pub fn revert_alter_collection(
        &self,
        result: &AlterCollectionResult,
        actor: &str,
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let current_ver = crate::lenses::collection_schema_version_conn(&tx, &result.collection)?;
        if current_ver != result.to_version {
            return Err(Error::FailedPrecondition(format!(
                "collection \"{}\" is at schema version {} (expected {}); revert newer schema proposals first",
                result.collection, current_ver, result.to_version
            )));
        }

        if result.created_collection {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
                params![result.collection],
                |r| r.get(0),
            )?;
            if count > 0 {
                return Err(Error::FailedPrecondition(format!(
                    "cannot revert creating collection \"{}\" because it has {count} active record(s)",
                    result.collection
                )));
            }
            tx.execute(
                "DELETE FROM collections WHERE name = ?1",
                params![result.collection],
            )?;
            tx.commit()?;
            return Ok(());
        }

        let Some(before_spec) = &result.before_spec else {
            return Err(Error::Internal(
                "missing before_spec in AlterCollectionResult".into(),
            ));
        };

        let step_lenses = crate::lenses::collection_lenses_conn(&tx, &result.collection)?;
        let active_step: Vec<crate::lenses::StoredLens> = step_lenses
            .into_iter()
            .filter(|l| l.from_version == result.from_version && l.to_version == result.to_version)
            .collect();

        // 1. Restore the prior collection schema & version FIRST so reverted records validate against it.
        let fields_json = serde_json::to_string(&before_spec.fields)
            .map_err(|e| Error::Internal(format!("serialize fields: {e}")))?;
        tx.execute(
            "UPDATE collections
             SET type_name = ?2, id_prefix = ?3, description = ?4, fields = ?5,
                 schema_version = ?6, update_time = ?7
             WHERE name = ?1",
            params![
                before_spec.name,
                before_spec.type_name,
                before_spec.id_prefix,
                before_spec.description,
                fields_json,
                result.from_version as i64,
                timefmt::now()
            ],
        )?;
        crate::lenses::delete_lenses_for_step_conn(
            &tx,
            &result.collection,
            result.from_version,
            result.to_version,
        )?;

        // 2. Project any records written or backfilled at `to_version` back to `from_version`.
        //    Untouched records still at `<= from_version` require zero writes!
        let js_target_fields: Vec<String> = active_step
            .iter()
            .flat_map(|l| match &l.step {
                crate::lenses::LensStep::JsAdditive { target_fields, .. } => target_fields.clone(),
                _ => Vec::new(),
            })
            .collect();

        struct RevertRow {
            id: String,
            owner: String,
            raw_data: String,
            rev: i64,
            create_time: String,
            delete_time: Option<String>,
        }
        let rows: Vec<RevertRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, owner, data, revision, create_time, delete_time
                 FROM records WHERE collection = ?1 AND schema_version >= ?2",
            )?;
            let mapped = stmt.query_map(
                params![result.collection, result.to_version as i64],
                |r| {
                    Ok(RevertRow {
                        id: r.get(0)?,
                        owner: r.get(1)?,
                        raw_data: r.get(2)?,
                        rev: r.get(3)?,
                        create_time: r.get(4)?,
                        delete_time: r.get(5)?,
                    })
                },
            )?;
            mapped.collect::<std::result::Result<_, _>>()?
        };

        let now = timefmt::now();
        for RevertRow {
            id,
            owner,
            raw_data,
            rev,
            create_time,
            delete_time,
        } in rows
        {
            let mut data: Map<String, Value> = serde_json::from_str(&raw_data)
                .map_err(|e| Error::Internal(format!("stored record JSON invalid: {e}")))?;
            if !active_step.is_empty() {
                crate::lenses::project_record_data(
                    &mut data,
                    result.to_version,
                    result.from_version,
                    &active_step,
                    None,
                )?;
            }
            for tf in &js_target_fields {
                data.remove(tf);
            }
            // Archive any top-level fields added in `to_version` that did not exist
            // on `before_spec` under `ext._reverted` so post-migration v2 edits
            // validate cleanly against `before_spec` without losing data.
            let allowed_v1: std::collections::HashSet<&str> = before_spec
                .fields
                .iter()
                .map(|f| f.name.as_str())
                .collect();
            let extra_keys: Vec<String> = data
                .keys()
                .filter(|k| k.as_str() != "ext" && !allowed_v1.contains(k.as_str()))
                .cloned()
                .collect();
            if !extra_keys.is_empty() {
                let mut archived = Map::new();
                for k in extra_keys {
                    if let Some(v) = data.remove(&k) {
                        if !v.is_null() {
                            archived.insert(k, v);
                        }
                    }
                }
                if !archived.is_empty() {
                    let ext = data
                        .entry("ext".to_string())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if !ext.is_object() {
                        *ext = Value::Object(Map::new());
                    }
                    ext.as_object_mut()
                        .unwrap()
                        .insert("reverted".into(), Value::Object(archived));
                }
            }
            if delete_time.is_none() {
                before_spec.validate(&mut data)?;
            }
            let new_rev = rev + 1;
            let data_json = Value::Object(data.clone()).to_string();
            tx.execute(
                "UPDATE records SET data = ?3, revision = ?4, update_time = ?5, schema_version = ?6
                 WHERE collection = ?1 AND id = ?2",
                params![
                    result.collection,
                    id,
                    data_json,
                    new_rev,
                    now,
                    result.from_version as i64
                ],
            )?;
            let snapshot_res = crate::Resource {
                collection: result.collection.clone(),
                id: id.clone(),
                owner,
                data,
                revision: new_rev,
                created_by: None,
                create_time,
                update_time: now.clone(),
                delete_time,
            };
            tx.execute(
                "INSERT INTO changes (collection, id, revision, op, actor, patch, snapshot, time)
                 VALUES (?1, ?2, ?3, 'update', ?4, NULL, ?5, ?6)",
                params![
                    snapshot_res.collection,
                    snapshot_res.id,
                    snapshot_res.revision,
                    actor,
                    snapshot_res.to_json().to_string(),
                    now
                ],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Computes up to `sample_limit` live before/after diffs for an `AlterCollection`
    /// op, strictly restricted to `owners` (used in `view_proposal` for admins only).
    pub fn sample_alter_collection_diffs(
        &self,
        collection: &str,
        lenses: &[crate::lenses::LensStep],
        sample_limit: usize,
        owners: Option<&[String]>,
        js_eval: Option<crate::lenses::JsComputeFn<'_>>,
    ) -> Result<Vec<Value>> {
        if sample_limit == 0 || lenses.is_empty() {
            return Ok(Vec::new());
        }
        if self.collection(collection).is_err() {
            return Ok(Vec::new());
        }
        let current_ver = self.collection_schema_version(collection)?;
        let list = self.list_with_js(
            collection,
            &ListParams {
                max_page_size: Some(sample_limit.min(10) as i64),
                owners: owners.map(|o| o.to_vec()),
                ..Default::default()
            },
            js_eval,
        )?;
        let synthetic_lenses: Vec<crate::lenses::StoredLens> = lenses
            .iter()
            .enumerate()
            .map(|(i, step)| crate::lenses::StoredLens {
                id: format!("preview_{i}"),
                collection: collection.to_string(),
                from_version: current_ver,
                to_version: current_ver + 1,
                proposal_id: None,
                step: step.clone(),
                create_time: String::new(),
            })
            .collect();
        let mut samples = Vec::with_capacity(list.results.len());
        for rec in list.results {
            let before = Value::Object(rec.data.clone());
            let mut after_map = rec.data.clone();
            crate::lenses::project_record_data(
                &mut after_map,
                current_ver,
                current_ver + 1,
                &synthetic_lenses,
                js_eval,
            )?;
            let after = Value::Object(after_map);
            samples.push(json!({
                "path": rec.path(),
                "before": before,
                "after": after,
            }));
        }
        Ok(samples)
    }
}

fn blast_radius_for_collection_conn(
    conn: &rusqlite::Connection,
    collection: &str,
    changes: &[bindings::SchemaChange],
) -> Result<Vec<BlastRadiusWarning>> {
    let mut impacted: Vec<(&str, &str)> = Vec::new();
    for ch in changes {
        if ch.tier != bindings::EvolutionTier::Breaking {
            continue;
        }
        if let Some(field) = ch.field.as_deref() {
            impacted.push((field, ch.summary.as_str()));
        }
    }
    if impacted.is_empty() {
        return Ok(Vec::new());
    }

    let mut stmt = conn.prepare(
        "SELECT id, app_id, app_collection, schema_version, filter, defaults, field_map
         FROM app_collection_bindings
         WHERE target_collection = ?1
         ORDER BY app_id ASC, schema_version DESC",
    )?;
    let rows = stmt.query_map(params![collection], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
        ))
    })?;

    let mut warnings = Vec::new();
    for row in rows {
        let (binding_id, app_id, app_collection, schema_version, filter_str, defaults_raw, fm_raw) =
            row?;
        let defaults: Map<String, Value> = serde_json::from_str(&defaults_raw).unwrap_or_default();
        let field_map: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&fm_raw).unwrap_or_default();
        let mut filter_fields = std::collections::HashSet::new();
        if let Some(f) = filter_str.as_deref() {
            if let Ok(Some(ast)) = crate::filter::parse(f) {
                crate::lenses::collect_filter_fields(&ast, &mut filter_fields);
            }
        }
        for (field, summary) in &impacted {
            let in_map = field_map
                .values()
                .any(|v| v == field || v.starts_with(&format!("{field}.")));
            let in_defaults = defaults.contains_key(*field);
            let in_filter = filter_fields
                .iter()
                .any(|f| f == field || f.starts_with(&format!("{field}.")));
            if in_map || in_defaults || in_filter {
                let where_used = if in_map {
                    "field_map"
                } else if in_filter {
                    "filter"
                } else {
                    "defaults"
                };
                warnings.push(BlastRadiusWarning {
                    app_id: app_id.clone(),
                    binding_id: binding_id.clone(),
                    app_collection: app_collection.clone(),
                    schema_version: schema_version.max(1) as u32,
                    field: (*field).to_string(),
                    reason: format!(
                        "apps/{app_id} binding ({where_used}) references \"{field}\" ({summary})"
                    ),
                });
            }
        }
    }
    Ok(warnings)
}

fn apply_alter_collection_conn(
    conn: &rusqlite::Connection,
    collection: &str,
    spec: &schema::Collection,
    lenses: &[crate::lenses::LensStep],
    proposal_id: Option<&str>,
    actor: &str,
    js_eval: Option<crate::lenses::JsComputeFn<'_>>,
) -> Result<(AlterCollectionResult, bindings::SchemaDiff)> {
    if collection == "people" {
        return Err(Error::invalid(
            "the built-in \"people\" collection cannot be altered",
        ));
    }
    let normalized = schema::normalize_collection_spec(spec)?;
    if normalized.name != collection {
        return Err(Error::invalid(format!(
            "alter_collection spec.name \"{}\" does not match collection \"{collection}\"",
            normalized.name
        )));
    }

    let before_spec = if crate::store::collection_exists_conn(conn, collection)? {
        Some(crate::store::get_collection_conn(conn, collection)?)
    } else {
        None
    };

    // Validate lens steps (including strict additive-only enforcement for JsAdditive).
    crate::lenses::validate_lens_steps(lenses, before_spec.as_ref(), &normalized)?;

    // Gather household collections for diffing and reference validation.
    let mut household: Vec<schema::Collection> = vec![schema::people_collection()];
    {
        let mut stmt = conn.prepare(
            "SELECT name, type_name, id_prefix, description, fields FROM collections ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| {
            let fields_raw: String = r.get(4)?;
            let fields: Vec<schema::Field> = serde_json::from_str(&fields_raw).unwrap_or_default();
            Ok(schema::Collection {
                name: r.get(0)?,
                type_name: r.get(1)?,
                id_prefix: r.get(2)?,
                description: r.get(3)?,
                fields,
            })
        })?;
        for r in rows {
            household.push(r?);
        }
    }

    let old_slice: Vec<schema::Collection> = before_spec.iter().cloned().collect();
    let diff = bindings::classify_schema_diff(&old_slice, std::slice::from_ref(&normalized), &household);
    let blast_radius = blast_radius_for_collection_conn(conn, collection, &diff.changes)?;

    let now = timefmt::now();
    let fields_json = serde_json::to_string(&normalized.fields)
        .map_err(|e| Error::Internal(format!("serialize fields: {e}")))?;

    let (from_version, to_version, created_collection) = match &before_spec {
        None => {
            conn.execute(
                "INSERT INTO collections (name, type_name, id_prefix, description, fields, created_by, create_time, update_time, schema_version)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, 1)",
                params![
                    normalized.name,
                    normalized.type_name,
                    normalized.id_prefix,
                    normalized.description,
                    fields_json,
                    actor,
                    now
                ],
            )?;
            (0u32, 1u32, true)
        }
        Some(_) => {
            let from_ver = crate::lenses::collection_schema_version_conn(conn, collection)?;
            let to_ver = from_ver + 1;
            conn.execute(
                "UPDATE collections
                 SET type_name = ?2, id_prefix = ?3, description = ?4, fields = ?5,
                     schema_version = ?6, update_time = ?7
                 WHERE name = ?1",
                params![
                    normalized.name,
                    normalized.type_name,
                    normalized.id_prefix,
                    normalized.description,
                    fields_json,
                    to_ver as i64,
                    now
                ],
            )?;
            (from_ver, to_ver, false)
        }
    };

    let mut stored_lenses = Vec::with_capacity(lenses.len());
    for step in lenses {
        stored_lenses.push(crate::lenses::insert_lens_conn(
            conn,
            collection,
            from_version,
            to_version,
            proposal_id,
            step,
        )?);
    }

    if let Some(pid) = proposal_id {
        crate::lenses::record_proposal_collection_conn(
            conn,
            pid,
            collection,
            from_version,
            to_version,
        )?;
    }

    // Validate all active records in `collection` through the updated lens chain,
    // and apply opt-in lightweight backfill ONLY for `JsAdditive { backfill: true }`.
    let all_lenses = crate::lenses::collection_lenses_conn(conn, collection)?;
    let backfill_js_steps: Vec<(&[String], &str)> = lenses
        .iter()
        .filter_map(|s| match s {
            crate::lenses::LensStep::JsAdditive {
                target_fields,
                script,
                backfill: true,
            } => Some((target_fields.as_slice(), script.as_str())),
            _ => None,
        })
        .collect();

    let rows: Vec<(String, String, String, i64, String, i64)> = {
        let mut stmt = conn.prepare(
            "SELECT id, owner, data, revision, create_time, schema_version
             FROM records WHERE collection = ?1 AND delete_time IS NULL",
        )?;
        let mapped = stmt.query_map(params![collection], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })?;
        mapped.collect::<std::result::Result<_, _>>()?
    };

    let mut records_validated = 0usize;
    let mut records_backfilled = 0usize;
    for (id, owner, raw_data, rev, create_time, row_ver) in rows {
        let row_ver = row_ver.max(1) as u32;
        let mut projected: Map<String, Value> = serde_json::from_str(&raw_data)
            .map_err(|e| Error::Internal(format!("stored record JSON invalid: {e}")))?;
        crate::lenses::project_record_data(
            &mut projected,
            row_ver,
            to_version,
            &all_lenses,
            js_eval,
        )?;
        normalized.validate(&mut projected).map_err(|e| {
            Error::invalid(format!(
                "record {collection}/{id} fails validation against new schema v{to_version}: {e}"
            ))
        })?;
        records_validated += 1;

        if !backfill_js_steps.is_empty() {
            let mut raw_map: Map<String, Value> = serde_json::from_str(&raw_data)
                .map_err(|e| Error::Internal(format!("stored record JSON invalid: {e}")))?;
            let mut patch_map = Map::new();
            for (target_fields, _script) in &backfill_js_steps {
                for tf in *target_fields {
                    if let Some(val) = projected.get(tf) {
                        raw_map.insert(tf.clone(), val.clone());
                        patch_map.insert(tf.clone(), val.clone());
                    }
                }
            }
            if !patch_map.is_empty() {
                let new_rev = rev + 1;
                let updated_json = Value::Object(raw_map.clone()).to_string();
                conn.execute(
                    "UPDATE records SET data = ?3, revision = ?4, update_time = ?5, schema_version = ?6
                     WHERE collection = ?1 AND id = ?2",
                    params![
                        collection,
                        id,
                        updated_json,
                        new_rev,
                        now,
                        to_version as i64
                    ],
                )?;
                let snapshot_res = crate::Resource {
                    collection: collection.to_string(),
                    id: id.clone(),
                    owner,
                    data: raw_map,
                    revision: new_rev,
                    created_by: None,
                    create_time,
                    update_time: now.clone(),
                    delete_time: None,
                };
                conn.execute(
                    "INSERT INTO changes (collection, id, revision, op, actor, patch, snapshot, time)
                     VALUES (?1, ?2, ?3, 'update', ?4, ?5, ?6, ?7)",
                    params![
                        snapshot_res.collection,
                        snapshot_res.id,
                        snapshot_res.revision,
                        actor,
                        Value::Object(patch_map).to_string(),
                        snapshot_res.to_json().to_string(),
                        now
                    ],
                )?;
                records_backfilled += 1;
            }
        }
    }

    Ok((
        AlterCollectionResult {
            collection: collection.to_string(),
            from_version,
            to_version,
            before_spec,
            created_collection,
            lenses: stored_lenses,
            records_validated,
            records_backfilled,
            blast_radius,
        },
        diff,
    ))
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

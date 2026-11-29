//! Proposals: suggested changes that wait for an admin.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | Propose | `POST /v1/proposals` | apps with `proposals:write`, members (app installs only), admins |
//! | List | `GET /v1/proposals?state=open` | admins see all; others their own |
//! | One | `GET /v1/proposals/{id}` | admins, the proposer |
//! | Approve | `POST /v1/proposals/{id}:approve` | admins |
//! | Reject | `POST /v1/proposals/{id}:reject` `{"reason": "..."}` | admins, or the proposer to withdraw |
//! | Undo | `POST /v1/proposals/{id}:revert` | admins |
//!
//! Bodies:
//!
//! ```json
//! {"kind": "app_install", "title": "Install Chores", "summary": "...", "files": {"manifest.json": "<base64>"}}
//! {"kind": "record_changes", "title": "Link 214 receipts", "summary": "...",
//!  "changes": [{"op": "update", "path": "receipts/r1", "patch": {"ext": {"steward": {"same_as": "receipts/r9"}}}},
//!              {"op": "create", "collection": "events", "body": {...}},
//!              {"op": "delete", "path": "receipts/r9"}]}
//! ```
//!
//! Approving applies every change through the normal checks (as the
//! approving admin), so triggers fire and the change log records it. If any
//! change fails, the ones already made are undone and the proposal is
//! marked `failed`. Reverting undoes an applied proposal, refusing records
//! someone changed since.

use std::collections::HashMap;

use axum::extract::{Path, Query, State};
use homestead_core::app::decode_files;
use homestead_core::bindings::{
    self, Binding, CollectionResolution, NewBinding, SchemaMigrationResult,
};
use homestead_core::lenses::LensStep;
use homestead_core::proposal::{
    diff, editable, normalize_proposal_ops, AlterCollectionResult, Change, Proposal, ProposalOp,
    SchemaMigrationPayload, UpsertBindingPayload,
};
use homestead_core::{Access, Error, Principal, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ops, runtime, ApiError, ApiResult, AppState, Hub};

fn may_propose(who: &Principal, kind: &str) -> std::result::Result<(), ApiError> {
    let ok = match who {
        _ if who.is_admin() => true,
        Principal::App {
            scopes,
            person: None,
            ..
        } => scopes.iter().any(|s| s == "proposals:write"),
        Principal::Person {
            role: homestead_core::Role::Member,
            ..
        } => matches!(kind, "app_install" | "source_install"),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(ApiError(Error::PermissionDenied(format!(
            "{} can't propose {kind}",
            who.path()
        ))))
    }
}

fn changes_of(payload: &Value) -> Result<Vec<Change>> {
    serde_json::from_value(payload.get("changes").cloned().unwrap_or(Value::Null))
        .map_err(|e| Error::invalid(format!("changes aren't valid: {e}")))
}

/// Applies caller-scoped view rules to a proposal before returning it.
///
/// - For `upsert_binding` previews, `sample_projections` is computed dynamically
///   strictly within `who`'s read permissions and `visible_owners()`.
/// - For `alter_collection` op previews, `sample_diffs` is computed dynamically
///   strictly within `who`'s read permissions and `visible_owners()`, and
///   cleared to `[]` whenever `who` cannot read that collection.
pub(crate) fn view_proposal(hub: &Hub, who: &Principal, mut p: Proposal) -> Proposal {
    if p.kind == "upsert_binding" {
        let samples = p
            .preview
            .get("binding")
            .cloned()
            .and_then(|v| serde_json::from_value::<NewBinding>(v).ok())
            .filter(|nb| who.can(Access::Read, &nb.target_collection))
            .and_then(|nb| {
                let owners = who.visible_owners();
                hub.store
                    .sample_upsert_binding_projections(&nb, 5, owners.as_deref())
                    .ok()
            })
            .unwrap_or_default();
        if let Some(obj) = p.preview.as_object_mut() {
            obj.insert("sample_projections".into(), Value::Array(samples));
        }
    }
    if let Some(op_previews) = p.preview.get_mut("ops").and_then(Value::as_array_mut) {
        let owners = who.visible_owners();
        for op_prev in op_previews.iter_mut() {
            let op_kind = op_prev.get("op").and_then(Value::as_str).unwrap_or("");
            if op_kind == "alter_collection" {
                let coll = op_prev
                    .get("collection")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let lenses: Vec<LensStep> = op_prev
                    .get("lenses")
                    .cloned()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let samples = if !coll.is_empty() && who.can(Access::Read, &coll) {
                    hub.store
                        .sample_alter_collection_diffs(
                            &coll,
                            &lenses,
                            5,
                            owners.as_deref(),
                            Some(&runtime::eval_pure_compute),
                        )
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                if let Some(obj) = op_prev.as_object_mut() {
                    obj.insert("sample_diffs".into(), Value::Array(samples));
                }
            } else if op_kind == "upsert_binding" {
                let samples = op_prev
                    .get("binding")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<NewBinding>(v).ok())
                    .filter(|nb| who.can(Access::Read, &nb.target_collection))
                    .and_then(|nb| {
                        hub.store
                            .sample_upsert_binding_projections(&nb, 5, owners.as_deref())
                            .ok()
                    })
                    .unwrap_or_default();
                if let Some(obj) = op_prev.as_object_mut() {
                    obj.insert("sample_projections".into(), Value::Array(samples));
                }
            }
        }
    }
    p
}

pub async fn create(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    ok_json(propose(&hub, &who, &body)?)
}

/// Amends an `open` proposal (e.g., attaching lenses, additive JS transforms,
/// or compatibility bindings to a breaking `:syncSchema` proposal) and
/// recomputes its dry-run preview.
pub async fn amend(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    let existing = hub.store.proposal(&id)?;
    if !who.is_admin() && existing.proposer != who.path() {
        return Err(ApiError(Error::PermissionDenied(
            "only admins or the proposer can amend an open proposal".into(),
        )));
    }
    if existing.state != "open" {
        return Err(ApiError(Error::FailedPrecondition(format!(
            "only open proposals can be amended; proposals/{id} is {}",
            existing.state
        ))));
    }
    let title = body
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(&existing.title);
    let summary = body
        .get("summary")
        .and_then(Value::as_str)
        .unwrap_or(&existing.summary);
    let (kind, ops_list) = normalize_proposal_ops(&body)?;
    may_propose(&who, &kind)?;
    let (payload, preview) = build_proposal_payload_and_preview(&hub, &who, &kind, &ops_list, &body)?;
    let updated = hub
        .store
        .amend_proposal(&id, &kind, title, summary, &payload, &preview)?;
    ok_json(view_proposal(&hub, &who, updated))
}

/// Returns the schema evolution history for a household collection (backed by
/// applied proposals and `collection_lenses`).
pub async fn collection_history(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(collection): Path<String>,
) -> ApiResult {
    if !who.is_admin() && !who.can(Access::Read, &collection) && !who.can(Access::Read, "schema") {
        return Err(ApiError(Error::PermissionDenied(format!(
            "{} can't read schema history for \"{collection}\"",
            who.path()
        ))));
    }
    // Verify collection exists.
    hub.store.collection(&collection)?;
    let schema_version = hub.store.collection_schema_version(&collection)?;
    let lenses = hub.store.collection_lenses(&collection)?;
    let history = hub.store.collection_history(&collection)?;
    ok_json(json!({
        "collection": collection,
        "schema_version": schema_version,
        "lenses": lenses,
        "history": history,
    }))
}

/// Runs dry-run previews for a unified `ops` list without mutating the database.
/// Shared by `propose`, `amend`, and MCP `sandbox_test_proposal`.
pub fn preview_ops(
    hub: &Hub,
    who: &Principal,
    ops_list: &[ProposalOp],
) -> std::result::Result<Vec<Value>, ApiError> {
    let mut op_previews = Vec::with_capacity(ops_list.len());
    let mut pending_specs: HashMap<String, homestead_core::Collection> = HashMap::new();

    for op in ops_list {
        let preview = match op {
            ProposalOp::AlterCollection {
                collection,
                spec,
                lenses,
            } => {
                let prev = hub.store.preview_alter_collection(
                    collection,
                    spec,
                    lenses,
                    &who.path(),
                    Some(&runtime::eval_pure_compute),
                )?;
                pending_specs.insert(collection.clone(), spec.clone());
                prev
            }
            ProposalOp::MutateRecord { change } => {
                match change {
                    Change::Update { path, .. } | Change::Delete { path } => {
                        let (coll, id) = ops::split_path(path)?;
                        ops::visible(hub, who, coll, id, Access::Read)?;
                    }
                    Change::Create { collection, .. } => {
                        who.check(Access::Read, collection, None)?;
                    }
                }
                let mut previews = hub.store.dry_run(std::slice::from_ref(change))?;
                let mut item = previews.pop().unwrap_or_else(|| json!({}));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("op".into(), json!("mutate_record"));
                }
                item
            }
            ProposalOp::UpsertBinding { binding } => {
                if let Some(new_spec) = pending_specs.get(&binding.target_collection) {
                    // Validate field_map targets against the pending AlterCollection spec.
                    let valid_fields: std::collections::HashSet<&str> =
                        new_spec.fields.iter().map(|f| f.name.as_str()).collect();
                    for target in binding.field_map.values() {
                        if !target.starts_with("ext.") && !valid_fields.contains(target.as_str()) {
                            return Err(ApiError(Error::invalid(format!(
                                "field_map target \"{target}\" must be a field on \"{}\" or ext.<namespace>.<key>",
                                binding.target_collection
                            ))));
                        }
                    }
                    let replaces = hub
                        .store
                        .resolve_binding(
                            &binding.app_id,
                            &binding.app_collection,
                            Some(binding.schema_version),
                        )
                        .ok()
                        .flatten();
                    json!({
                        "op": "upsert_binding",
                        "binding": binding,
                        "target_collection": binding.target_collection,
                        "replaces_binding": replaces,
                        "sample_projections": [],
                    })
                } else {
                    let mut prev = hub.store.preview_upsert_binding(binding, 0, None)?;
                    if let Some(obj) = prev.as_object_mut() {
                        obj.insert("op".into(), json!("upsert_binding"));
                    }
                    prev
                }
            }
            ProposalOp::SyncAppSchema { payload } => {
                hub.store.app(&payload.app_id)?;
                let mut prev = hub.store.preview_schema_migration(payload)?;
                if let Some(obj) = prev.as_object_mut() {
                    obj.insert("op".into(), json!("sync_app_schema"));
                }
                prev
            }
            ProposalOp::InstallApp {
                files,
                sandbox_preview_url,
            } => {
                let raw = json!({"files": files});
                let decoded = decode_files(&raw)?;
                let preview = hub.store.preview_install(&decoded)?;
                let mut preview_val = serde_json::to_value(preview)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                if let Some(url) = sandbox_preview_url {
                    preview_val["sandbox_preview_url"] = json!(url);
                }
                if let Some(obj) = preview_val.as_object_mut() {
                    obj.insert("op".into(), json!("install_app"));
                }
                preview_val
            }
            ProposalOp::InstallSource { files } => {
                let raw = json!({"files": files});
                let decoded = decode_files(&raw)?;
                let preview = hub.store.preview_source_install(&decoded)?;
                let mut preview_val = serde_json::to_value(preview)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                if let Some(obj) = preview_val.as_object_mut() {
                    obj.insert("op".into(), json!("install_source"));
                }
                preview_val
            }
        };
        op_previews.push(preview);
    }
    Ok(op_previews)
}

fn build_proposal_payload_and_preview(
    hub: &Hub,
    who: &Principal,
    kind: &str,
    ops_list: &[ProposalOp],
    raw_body: &Value,
) -> std::result::Result<(Value, Value), ApiError> {
    // If the caller sent a legacy single-kind proposal (no explicit `ops` array),
    // preserve exact legacy payload and top-level preview keys while also
    // embedding `ops` so both legacy and unified paths stay cohesive.
    let is_legacy = raw_body.get("ops").is_none();
    if is_legacy {
        match kind {
            "app_install" => {
                let files = decode_files(raw_body)?;
                let preview = hub.store.preview_install(&files)?;
                let mut preview_val = serde_json::to_value(preview)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                if let Some(url) = raw_body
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
                {
                    preview_val["sandbox_preview_url"] = json!(url);
                }
                return Ok((json!({"files": raw_body["files"]}), preview_val));
            }
            "source_install" => {
                let files = decode_files(raw_body)?;
                let preview = hub.store.preview_source_install(&files)?;
                let preview_val = serde_json::to_value(preview)
                    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
                return Ok((json!({"files": raw_body["files"]}), preview_val));
            }
            "record_changes" => {
                let changes = changes_of(raw_body)?;
                for c in &changes {
                    match c {
                        Change::Update { path, .. } | Change::Delete { path } => {
                            let (coll, id) = ops::split_path(path)?;
                            ops::visible(hub, who, coll, id, Access::Read)?;
                        }
                        Change::Create { collection, .. } => {
                            who.check(Access::Read, collection, None)?;
                        }
                    }
                }
                let previews = hub.store.dry_run(&changes)?;
                return Ok((
                    json!({"changes": changes}),
                    json!({"count": previews.len(), "changes": previews}),
                ));
            }
            "schema_migration" => {
                let mut payload: SchemaMigrationPayload =
                    serde_json::from_value(raw_body.clone()).map_err(|e| {
                        ApiError(Error::invalid(format!(
                            "schema_migration payload isn't valid: {e}"
                        )))
                    })?;
                hub.store.app(&payload.app_id)?;
                let preview = hub.store.preview_schema_migration(&payload)?;
                if payload.changes.is_empty() {
                    if let Ok(changes) = serde_json::from_value(preview["changes"].clone()) {
                        payload.changes = changes;
                    }
                }
                return Ok((
                    serde_json::to_value(&payload)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
                    preview,
                ));
            }
            "upsert_binding" => {
                let nb = parse_upsert_binding_input(raw_body)?;
                let preview = hub.store.preview_upsert_binding(&nb, 0, None)?;
                let payload = UpsertBindingPayload { binding: nb };
                return Ok((
                    serde_json::to_value(&payload)
                        .map_err(|e| ApiError(Error::Internal(e.to_string())))?,
                    preview,
                ));
            }
            _ => {}
        }
    }

    let op_previews = preview_ops(hub, who, ops_list)?;
    let blast_radius: Vec<Value> = op_previews
        .iter()
        .filter_map(|p| p.get("blast_radius").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect();
    let payload = json!({ "ops": ops_list });
    let preview = json!({
        "ops": op_previews,
        "op_count": ops_list.len(),
        "blast_radius": blast_radius,
    });
    Ok((payload, preview))
}

/// Makes a proposal. Shared by the API and the MCP tools.
pub fn propose(hub: &Hub, who: &Principal, body: &Value) -> std::result::Result<Value, ApiError> {
    if body.get("ops").is_none() {
        if let Some(raw_kind) = body.get("kind").and_then(Value::as_str) {
            if matches!(
                raw_kind,
                "app_install"
                    | "source_install"
                    | "record_changes"
                    | "schema_migration"
                    | "upsert_binding"
            ) {
                may_propose(who, raw_kind)?;
            }
        }
    }
    let (kind, ops_list) = normalize_proposal_ops(body)?;
    may_propose(who, &kind)?;
    let title = body.get("title").and_then(Value::as_str).unwrap_or("");
    let summary = body.get("summary").and_then(Value::as_str).unwrap_or("");
    let (payload, preview) = build_proposal_payload_and_preview(hub, who, &kind, &ops_list, body)?;
    let proposal =
        hub.store
            .create_proposal(&kind, title, summary, &who.path(), &payload, &preview)?;
    serde_json::to_value(view_proposal(hub, who, proposal))
        .map_err(|e| ApiError(Error::Internal(e.to_string())))
}

#[derive(Deserialize)]
pub struct ListQuery {
    state: Option<String>,
}

pub async fn list(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<ListQuery>,
) -> ApiResult {
    let proposer = if who.is_admin() {
        None
    } else {
        Some(who.path())
    };
    let results: Vec<Proposal> = hub
        .store
        .proposals(q.state.as_deref(), proposer.as_deref())?
        .into_iter()
        .map(|p| view_proposal(&hub, &who, p))
        .collect();
    ok_json(json!({"results": results}))
}

pub async fn get(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    let p = hub.store.proposal(&id)?;
    if !who.is_admin() && p.proposer != who.path() {
        return Err(ApiError(Error::NotFound(format!(
            "proposals/{id} not found"
        ))));
    }
    ok_json(view_proposal(&hub, &who, p))
}

pub async fn method(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let body = crate::parse_json(&body)?;
    let Some((id, method)) = id_method.split_once(':') else {
        return Err(ApiError(Error::NotFound(format!(
            "no method at proposals/{id_method}"
        ))));
    };
    match method {
        "approve" => {
            who.require_admin()?;
            let p = hub.store.proposal(id)?;
            if p.state != "open" {
                return Err(ApiError(Error::FailedPrecondition(format!(
                    "proposals/{id} is {}",
                    p.state
                ))));
            }
            let payload = hub.store.proposal_payload(id)?;
            let is_ops_payload = payload.get("ops").is_some();
            // Pre-validate approve-body overrides for legacy `schema_migration` so typos
            // return 400 Bad Request and leave the proposal open for retry.
            let migration_args = if !is_ops_payload && p.kind == "schema_migration" {
                Some(parse_migration_approve_args(&hub, &payload, &body)?)
            } else {
                None
            };
            let outcome = if is_ops_payload {
                apply_ops(&hub, &who, id, &payload)
            } else {
                match p.kind.as_str() {
                    "app_install" => apply_install(&hub, &who, &payload),
                    "source_install" => apply_source_install(&hub, &who, &payload),
                    "schema_migration" => {
                        let (mig_payload, explicit_bindings, resolutions) =
                            migration_args.expect("parsed migration args");
                        apply_schema_migration(
                            &hub,
                            &who,
                            &mig_payload,
                            &explicit_bindings,
                            &resolutions,
                        )
                    }
                    "upsert_binding" => apply_upsert_binding(&hub, &payload),
                    _ => apply_changes(&hub, &who, &payload),
                }
            };
            let decided = match outcome {
                Ok(result) => hub.store.decide_proposal(
                    id,
                    &["open"],
                    "applied",
                    &who.path(),
                    Some(&result),
                    None,
                )?,
                Err(e) => hub.store.decide_proposal(
                    id,
                    &["open"],
                    "failed",
                    &who.path(),
                    None,
                    Some(&e.to_string()),
                )?,
            };
            hub.store.log_auth(
                &who.path(),
                &format!("proposal.{}", decided.state),
                &decided.path,
            )?;
            ok_json(view_proposal(&hub, &who, decided))
        }
        "reject" => {
            let p = hub.store.proposal(id)?;
            if !who.is_admin() && p.proposer != who.path() {
                return Err(ApiError(Error::PermissionDenied(
                    "only admins or the proposer can reject".into(),
                )));
            }
            let reason = body.get("reason").and_then(Value::as_str);
            let rejected = hub.store.decide_proposal(
                id,
                &["open"],
                "rejected",
                &who.path(),
                None,
                reason,
            )?;
            ok_json(view_proposal(&hub, &who, rejected))
        }
        "revert" => {
            who.require_admin()?;
            let p = hub.store.proposal(id)?;
            if p.state != "applied" {
                return Err(ApiError(Error::FailedPrecondition(format!(
                    "only applied proposals can be undone; proposals/{id} is {}",
                    p.state
                ))));
            }
            let result = p.result.clone().unwrap_or(Value::Null);
            if result.get("undo").is_some() {
                revert_ops(&hub, &who, id, &result)?;
            } else {
                match p.kind.as_str() {
                    "app_install" => revert_install(&hub, &who, &result)?,
                    "source_install" => revert_source_install(&hub, &result)?,
                    "schema_migration" => revert_schema_migration(&hub, &result)?,
                    "upsert_binding" => revert_upsert_binding(&hub, &result)?,
                    _ => revert_changes(&hub, &who, &result)?,
                }
            }
            let done =
                hub.store
                    .decide_proposal(id, &["applied"], "reverted", &who.path(), None, None)?;
            hub.store
                .log_auth(&who.path(), "proposal.revert", &done.path)?;
            ok_json(view_proposal(&hub, &who, done))
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named \"{other}\""
        )))),
    }
}

/// Applies a unified `ops: Vec<ProposalOp>` proposal in order, recording a
/// compact `undo` journal. If any op fails mid-way, all earlier ops are
/// reverted in reverse order so nothing is left half-applied.
pub(crate) fn apply_ops_for_test(
    hub: &Hub,
    who: &Principal,
    proposal_id: &str,
    payload: &Value,
) -> Result<Value> {
    apply_ops(hub, who, proposal_id, payload)
}

fn apply_ops(hub: &Hub, who: &Principal, proposal_id: &str, payload: &Value) -> Result<Value> {
    let ops_list: Vec<ProposalOp> =
        serde_json::from_value(payload.get("ops").cloned().unwrap_or(Value::Null))
            .map_err(|e| Error::Internal(format!("stored proposal ops are invalid: {e}")))?;
    let actor = format!("proposals/{proposal_id}");
    let mut undo: Vec<Value> = Vec::with_capacity(ops_list.len());

    for (idx, op) in ops_list.iter().enumerate() {
        let step: Result<Value> = match op {
            ProposalOp::AlterCollection {
                collection,
                spec,
                lenses,
            } => {
                let res = hub.store.apply_alter_collection(
                    collection,
                    spec,
                    lenses,
                    Some(proposal_id),
                    &actor,
                    Some(&runtime::eval_pure_compute),
                )?;
                let data = serde_json::to_value(res).map_err(|e| Error::Internal(e.to_string()))?;
                Ok(json!({ "op": "alter_collection", "data": data }))
            }
            ProposalOp::MutateRecord { change } => {
                let res = apply_changes(hub, who, &json!({ "changes": [change] }))?;
                Ok(json!({ "op": "mutate_record", "data": res }))
            }
            ProposalOp::UpsertBinding { binding } => {
                let payload_val = serde_json::to_value(UpsertBindingPayload {
                    binding: binding.clone(),
                })
                .map_err(|e| Error::Internal(e.to_string()))?;
                let res = apply_upsert_binding(hub, &payload_val)?;
                Ok(json!({ "op": "upsert_binding", "data": res }))
            }
            ProposalOp::SyncAppSchema { payload } => {
                let res = apply_schema_migration(
                    hub,
                    who,
                    payload,
                    &payload.bindings,
                    &payload.collection_resolutions,
                )?;
                Ok(json!({ "op": "sync_app_schema", "data": res }))
            }
            ProposalOp::InstallApp { files, .. } => {
                let res = apply_install(hub, who, &json!({ "files": files }))?;
                Ok(json!({ "op": "install_app", "data": res }))
            }
            ProposalOp::InstallSource { files } => {
                let res = apply_source_install(hub, who, &json!({ "files": files }))?;
                Ok(json!({ "op": "install_source", "data": res }))
            }
        };

        match step {
            Ok(entry) => undo.push(entry),
            Err(e) => {
                let rollback_val = json!({ "undo": undo });
                let _ = revert_ops(hub, who, proposal_id, &rollback_val);
                return Err(Error::FailedPrecondition(format!(
                    "op #{idx} failed ({e}); the {} op(s) before it were undone",
                    undo.len()
                )));
            }
        }
    }

    Ok(json!({ "undo": undo }))
}

/// Reverts an applied `ops`-based proposal in reverse order.
fn revert_ops(hub: &Hub, who: &Principal, proposal_id: &str, result: &Value) -> Result<()> {
    let entries = result
        .get("undo")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let revert_actor = format!("proposals/{proposal_id}:revert");
    for entry in entries.iter().rev() {
        let op = entry.get("op").and_then(Value::as_str).unwrap_or("");
        let data = entry.get("data").unwrap_or(&Value::Null);
        match op {
            "install_app" => revert_install(hub, who, data)?,
            "install_source" => revert_source_install(hub, data)?,
            "upsert_binding" => revert_upsert_binding(hub, data)?,
            "sync_app_schema" => revert_schema_migration(hub, data)?,
            "mutate_record" => revert_changes(hub, who, data)?,
            "alter_collection" => {
                let parsed: AlterCollectionResult = serde_json::from_value(data.clone())
                    .map_err(|e| {
                        Error::Internal(format!("stored alter_collection result is invalid: {e}"))
                    })?;
                hub.store.revert_alter_collection(&parsed, &revert_actor)?;
            }
            other => {
                return Err(Error::Internal(format!(
                    "unknown undo entry op \"{other}\""
                )));
            }
        }
    }
    Ok(())
}

fn apply_install(hub: &Hub, who: &Principal, payload: &Value) -> Result<Value> {
    let files = decode_files(payload)?;
    let preview = hub.store.preview_install(&files)?;
    let app = hub.store.install_app(&files, &who.path())?;
    crate::pages::refresh_app_ide_files(hub, &app.id);
    hub.front_door.names_changed.notify_one();
    Ok(
        json!({"app": app.path, "version": app.version, "previous_version": preview.current_version}),
    )
}

fn revert_install(hub: &Hub, who: &Principal, result: &Value) -> Result<()> {
    let app = result["app"].as_str().unwrap_or_default();
    let id = app.strip_prefix("apps/").unwrap_or(app);
    match result["previous_version"].as_str() {
        Some(v) => hub.store.rollback_app(id, v).map(|_| ()),
        None => hub.store.uninstall_app(id, false, &who.path()).map(|_| ()),
    }
}

fn apply_source_install(hub: &Hub, who: &Principal, payload: &Value) -> Result<Value> {
    let files = decode_files(payload)?;
    let preview = hub.store.preview_source_install(&files)?;
    let src = hub.store.install_source(&files, &who.path())?;
    Ok(json!({
        "source": src.path,
        "version": src.version,
        "previous_version": preview.current_version
    }))
}

fn revert_source_install(hub: &Hub, result: &Value) -> Result<()> {
    let source = result["source"].as_str().unwrap_or_default();
    let id = source.strip_prefix("sources/").unwrap_or(source);
    match result["previous_version"].as_str() {
        Some(v) => hub.store.rollback_source(id, v).map(|_| ()),
        None => hub.store.uninstall_source(id),
    }
}

fn parse_upsert_binding_input(body: &Value) -> Result<NewBinding> {
    let raw = match body.get("binding") {
        Some(v) if !v.is_null() => v.clone(),
        _ => body.clone(),
    };
    serde_json::from_value(raw)
        .map_err(|e| Error::invalid(format!("binding payload isn't valid: {e}")))
}

fn parse_migration_approve_args(
    hub: &Hub,
    payload: &Value,
    approve_body: &Value,
) -> Result<(
    SchemaMigrationPayload,
    Vec<NewBinding>,
    HashMap<String, CollectionResolution>,
)> {
    let mig: SchemaMigrationPayload = serde_json::from_value(payload.clone())
        .map_err(|e| Error::Internal(format!("stored schema_migration payload is invalid: {e}")))?;

    let bindings = match approve_body.get("bindings") {
        None | Some(Value::Null) => mig.bindings.clone(),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let mut obj = item.as_object().cloned().ok_or_else(|| {
                    Error::invalid("each entry in bindings must be a JSON object")
                })?;
                if !obj.contains_key("app_id") {
                    obj.insert("app_id".into(), Value::String(mig.app_id.clone()));
                }
                if !obj.contains_key("schema_version") {
                    obj.insert("schema_version".into(), json!(mig.schema_version));
                }
                let nb: NewBinding = serde_json::from_value(Value::Object(obj))
                    .map_err(|e| Error::invalid(format!("bindings entry isn't valid: {e}")))?;
                if nb.app_id != mig.app_id {
                    return Err(Error::invalid(format!(
                        "binding app_id \"{}\" does not match \"{}\"",
                        nb.app_id, mig.app_id
                    )));
                }
                hub.store.validate_new_binding(&nb)?;
                out.push(nb);
            }
            out
        }
        Some(_) => {
            return Err(Error::invalid("bindings must be a JSON array of bindings"));
        }
    };

    let mut resolutions = mig.collection_resolutions.clone();
    match approve_body.get("collection_resolutions") {
        None | Some(Value::Null) => {}
        Some(v) => {
            let overrides: HashMap<String, CollectionResolution> =
                serde_json::from_value(v.clone()).map_err(|e| {
                    Error::invalid(format!("collection_resolutions isn't valid: {e}"))
                })?;
            resolutions.extend(overrides);
        }
    }

    Ok((mig, bindings, resolutions))
}

fn apply_schema_migration(
    hub: &Hub,
    who: &Principal,
    payload: &SchemaMigrationPayload,
    explicit_bindings: &[NewBinding],
    resolutions: &HashMap<String, CollectionResolution>,
) -> Result<Value> {
    let app_ns = match hub.store.app(&payload.app_id) {
        Ok(app) => ops::app_namespace_for(&app.id, &app.extensions),
        Err(_) => bindings::sanitize_namespace(&payload.app_id),
    };
    let result = hub.store.apply_schema_migration(
        &payload.app_id,
        payload.from_version,
        payload.schema_version,
        &payload.collections,
        explicit_bindings,
        resolutions,
        &app_ns,
        &who.path(),
    )?;
    if let Some(ref policy) = payload.access {
        hub.store
            .save_app_access_policy(&payload.app_id, payload.schema_version, policy)?;
    }
    serde_json::to_value(result).map_err(|e| Error::Internal(e.to_string()))
}

fn revert_schema_migration(hub: &Hub, result: &Value) -> Result<()> {
    let parsed: SchemaMigrationResult = serde_json::from_value(result.clone())
        .map_err(|e| Error::Internal(format!("stored schema_migration result is invalid: {e}")))?;
    hub.store.revert_schema_migration(&parsed)
}

fn apply_upsert_binding(hub: &Hub, payload: &Value) -> Result<Value> {
    let parsed: UpsertBindingPayload = serde_json::from_value(payload.clone())
        .map_err(|e| Error::Internal(format!("stored upsert_binding payload is invalid: {e}")))?;
    let nb = parsed.binding;
    let previous =
        hub.store
            .resolve_binding(&nb.app_id, &nb.app_collection, Some(nb.schema_version))?;
    let binding = hub.store.upsert_binding(nb)?;
    Ok(json!({
        "binding": binding,
        "previous_binding": previous,
    }))
}

fn revert_upsert_binding(hub: &Hub, result: &Value) -> Result<()> {
    let binding: Binding = serde_json::from_value(result["binding"].clone())
        .map_err(|e| Error::Internal(format!("stored upsert_binding result is invalid: {e}")))?;
    let previous: Option<Binding> =
        serde_json::from_value(result["previous_binding"].clone()).unwrap_or(None);
    match previous {
        Some(prev) => {
            hub.store.upsert_binding(NewBinding {
                app_id: prev.app_id,
                app_collection: prev.app_collection,
                schema_version: prev.schema_version,
                target_collection: prev.target_collection,
                filter: prev.filter,
                defaults: prev.defaults,
                field_map: prev.field_map,
            })?;
        }
        None => {
            hub.store.delete_binding(&binding.id)?;
        }
    }
    Ok(())
}

/// Applies changes in order. On failure, undoes the ones already applied.
fn apply_changes(hub: &Hub, who: &Principal, payload: &Value) -> Result<Value> {
    let changes = changes_of(payload)?;
    let mut applied: Vec<Value> = Vec::new();
    for c in &changes {
        let step = (|| -> Result<Value> {
            Ok(match c {
                Change::Create {
                    collection,
                    id,
                    body,
                } => {
                    let res = ops::create(hub, who, collection, id.as_deref(), body.clone())?;
                    json!({"op": "create", "path": res.path(), "revision": res.revision})
                }
                Change::Update { path, patch } => {
                    let (coll, id) = ops::split_path(path)?;
                    let before = editable(&hub.store.get(coll, id)?);
                    let res = ops::update(hub, who, coll, id, patch.clone(), None)?;
                    json!({"op": "update", "path": path, "before": before, "revision": res.revision})
                }
                Change::Delete { path } => {
                    let (coll, id) = ops::split_path(path)?;
                    let res = ops::delete(hub, who, coll, id, None)?;
                    json!({"op": "delete", "path": path, "revision": res.revision})
                }
            })
        })();
        match step {
            Ok(entry) => applied.push(entry),
            Err(e) => {
                let undo = json!({"applied": applied});
                let _ = revert_changes(hub, who, &undo);
                return Err(Error::FailedPrecondition(format!(
                    "{} failed ({e}); the {} change(s) before it were undone",
                    c.path(),
                    applied.len()
                )));
            }
        }
    }
    Ok(json!({"applied": applied}))
}

/// Undoes applied changes, newest first. Refuses records changed since.
fn revert_changes(hub: &Hub, who: &Principal, result: &Value) -> Result<()> {
    let applied = result["applied"].as_array().cloned().unwrap_or_default();
    // Each record must still be at the revision the proposal left it at.
    let mut last: std::collections::BTreeMap<String, i64> = Default::default();
    for entry in &applied {
        let path = entry["path"].as_str().unwrap_or_default().to_string();
        let rev = entry["revision"].as_i64().unwrap_or(0);
        let slot = last.entry(path).or_insert(rev);
        *slot = (*slot).max(rev);
    }
    for (path, rev) in &last {
        let (coll, id) = ops::split_path(path)?;
        let current = hub.store.get(coll, id)?;
        if current.revision != *rev {
            return Err(Error::FailedPrecondition(format!(
                "{path} has changed since; undo it by hand or from its history"
            )));
        }
    }
    for entry in applied.iter().rev() {
        let path = entry["path"].as_str().unwrap_or_default();
        let (coll, id) = ops::split_path(path)?;
        match entry["op"].as_str() {
            Some("create") => {
                ops::delete(hub, who, coll, id, None)?;
            }
            Some("update") => {
                let current = editable(&hub.store.get(coll, id)?);
                ops::update(hub, who, coll, id, diff(&current, &entry["before"]), None)?;
            }
            Some("delete") => {
                ops::undelete(hub, who, coll, id, None)?;
            }
            _ => {}
        }
    }
    Ok(())
}

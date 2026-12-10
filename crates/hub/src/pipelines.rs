//! Hub Pipeline Delivery Engine, background scheduler, watched-folder loop,
//! write-only webhook endpoint, and AEP HTTP routes for `/v1/sources*`,
//! `/v1/pipelines*`, and `/v1/ingest/{pipeline_id}`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap};
use axum::Json;
use homestead_core::app::{decode_files, parse_schedule};
use homestead_core::ingest::{
    parse_interval_seconds, FinishSourceRun, IngestItem, NewPipeline, SourceSecretsPatch,
    SourceTrigger, UpdatePipeline,
};
use homestead_core::{Error, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::source_runtime::{execute_source, guess_mime_from_name, FolderJail, SourceRunOptions};
use crate::{ok_json, preprocess, runtime, source_oauth, ApiError, ApiResult, AppState, Hub};

const SCHEDULER_TICK: Duration = Duration::from_secs(15);
const WATCH_TICK: Duration = Duration::from_secs(2);

/// Tracks per-pipeline in-flight locks so overlapping scheduled/watch runs never collide.
#[derive(Default)]
pub struct PipelineRunnerState {
    in_flight: Mutex<HashSet<String>>,
    /// Tracks `(pipeline_id, rel_path) -> (size, mtime, first_seen_stable, already_triggered)`
    watch_seen: Mutex<HashMap<(String, String), WatchFileState>>,
}

#[derive(Clone, Copy)]
struct WatchFileState {
    bytes: u64,
    mtime: u64,
    stable_since: Instant,
    dispatched: bool,
}

impl PipelineRunnerState {
    fn try_acquire(&self, pipeline_id: &str) -> bool {
        self.in_flight
            .lock()
            .expect("pipeline in_flight lock")
            .insert(pipeline_id.to_string())
    }

    fn release(&self, pipeline_id: &str) {
        self.in_flight
            .lock()
            .expect("pipeline in_flight lock")
            .remove(pipeline_id);
    }
}

struct InFlightGuard {
    hub: Arc<Hub>,
    pipeline_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.hub.pipelines.release(&self.pipeline_id);
    }
}

/// Starts background schedule and watched-folder loops inside the Tokio runtime.
pub fn start(hub: Arc<Hub>) {
    let weak_sched = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let mut last_tick_minute = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        loop {
            tokio::time::sleep(SCHEDULER_TICK).await;
            let Some(hub_sched) = weak_sched.upgrade() else {
                break;
            };
            let now_min = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
            let minute_advanced = now_min != last_tick_minute;
            if minute_advanced {
                last_tick_minute = now_min;
            }
            let Ok(pipelines) = hub_sched.store.list_pipelines() else {
                continue;
            };
            for pl in pipelines {
                if !pl.enabled {
                    continue;
                }
                let Ok(src) = hub_sched.store.source(&pl.source_id) else {
                    continue;
                };
                let sched_trigger = src.manifest.triggers.iter().find_map(|t| match t {
                    SourceTrigger::Schedule { every, cron, .. } => Some((every.clone(), cron.clone())),
                    _ => None,
                });
                let Some((every, cron_expr)) = sched_trigger else {
                    continue;
                };
                if !is_schedule_due(&pl, every.as_deref(), cron_expr.as_deref(), minute_advanced) {
                    continue;
                }
                let h = hub_sched.clone();
                let pid = pl.id.clone();
                tokio::spawn(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        run_pipeline_sync(&h, &pid, "schedule", None, SourceRunOptions::default())
                    })
                    .await;
                });
            }
        }
    });

    // Watched-folder polling & settle-debounce loop (works across macOS, Linux, iCloud Drive & NAS).
    let weak_watch = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let mut did_startup_sweep = false;
        loop {
            tokio::time::sleep(WATCH_TICK).await;
            let Some(hub_watch) = weak_watch.upgrade() else {
                break;
            };
            let Ok(pipelines) = hub_watch.store.list_pipelines() else {
                continue;
            };
            for pl in pipelines {
                if !pl.enabled {
                    continue;
                }
                let Some(folder) = pl.folder_path.as_deref() else {
                    continue;
                };
                let Ok(src) = hub_watch.store.source(&pl.source_id) else {
                    continue;
                };
                let Some(settle_ms) = src.manifest.triggers.iter().find_map(|t| match t {
                    SourceTrigger::Watch { settle_ms, .. } => Some(*settle_ms),
                    _ => None,
                }) else {
                    continue;
                };
                let allow_archive = src
                    .manifest
                    .capabilities
                    .fs
                    .as_ref()
                    .is_some_and(|f| f.mode == "read_and_archive");
                let Ok(jail) = FolderJail::open(folder, allow_archive) else {
                    continue;
                };
                let Ok(entries) = jail.list(None) else {
                    continue;
                };

                let now = Instant::now();
                let settle = if did_startup_sweep {
                    Duration::from_millis(settle_ms)
                } else {
                    Duration::from_millis(0)
                };
                let mut ready_files: Vec<Value> = Vec::new();
                {
                    let mut seen = hub_watch
                        .pipelines
                        .watch_seen
                        .lock()
                        .expect("watch_seen lock");
                    let mut current_keys = HashSet::new();
                    for entry in &entries {
                        let Some(rel) = entry.get("path").and_then(Value::as_str) else {
                            continue;
                        };
                        let bytes = entry.get("bytes").and_then(Value::as_u64).unwrap_or(0);
                        let mtime = entry.get("mtime").and_then(Value::as_u64).unwrap_or(0);
                        let key = (pl.id.clone(), rel.to_string());
                        current_keys.insert(key.clone());
                        let st = seen.entry(key).or_insert(WatchFileState {
                            bytes,
                            mtime,
                            stable_since: now,
                            dispatched: false,
                        });
                        if st.bytes != bytes || st.mtime != mtime {
                            st.bytes = bytes;
                            st.mtime = mtime;
                            st.stable_since = now;
                            st.dispatched = false;
                        } else if !st.dispatched && now.duration_since(st.stable_since) >= settle {
                            st.dispatched = true;
                            ready_files.push(entry.clone());
                        }
                    }
                    seen.retain(|key, _| key.0 != pl.id || current_keys.contains(key));
                }
                if !ready_files.is_empty() {
                    let h = hub_watch.clone();
                    let pid = pl.id.clone();
                    tokio::spawn(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            run_pipeline_sync(
                                &h,
                                &pid,
                                "watch",
                                Some(json!({ "files": ready_files })),
                                SourceRunOptions::default(),
                            )
                        })
                        .await;
                    });
                }
            }
            did_startup_sweep = true;
        }
    });
}

fn is_schedule_due(
    pl: &homestead_core::Pipeline,
    default_every: Option<&str>,
    default_cron: Option<&str>,
    minute_advanced: bool,
) -> bool {
    let eff = pl
        .schedule_override
        .as_deref()
        .or(default_every)
        .or(default_cron);
    let Some(expr) = eff else {
        return false;
    };
    if let Ok(interval_secs) = parse_interval_seconds(expr) {
        let Some(last) = pl.last_run_time.as_deref() else {
            return true;
        };
        let Ok(last_dt) = chrono::DateTime::parse_from_rfc3339(last) else {
            return true;
        };
        let elapsed = (chrono::Utc::now() - last_dt.with_timezone(&chrono::Utc)).num_seconds();
        return elapsed >= interval_secs as i64;
    }
    if !minute_advanced {
        return false;
    }
    let Ok(cron) = parse_schedule(expr) else {
        return false;
    };
    let now = chrono::Local::now();
    cron.is_time_matching(&now).unwrap_or(false)
}

/// Runs a pipeline end-to-end: executes the Source plugin, preprocesses blobs,
/// diffs against the Hub Pipeline Ledger, delivers to the target app's `intake`
/// handler, and records `source_runs` + `ingested_items`.
pub fn run_pipeline_sync(
    hub: &Arc<Hub>,
    pipeline_id: &str,
    trigger_kind: &str,
    extra_event: Option<Value>,
    opts: SourceRunOptions,
) -> Result<homestead_core::SourceRun> {
    if !hub.pipelines.try_acquire(pipeline_id) {
        return Err(Error::FailedPrecondition(
            "this pipeline is already running".into(),
        ));
    }
    let _guard = InFlightGuard {
        hub: hub.clone(),
        pipeline_id: pipeline_id.to_string(),
    };

    let pl = hub.store.pipeline(pipeline_id)?;
    let src = hub.store.source(&pl.source_id)?;
    let trigger = select_trigger(&src.manifest.triggers, trigger_kind)?;
    let script_bytes = hub.store.source_file(&src.id, trigger.handler_file())?;
    let script = String::from_utf8(script_bytes)
        .map_err(|_| Error::invalid("source handler is not valid UTF-8"))?;

    let run = hub.store.start_source_run(pipeline_id, trigger_kind)?;

    let mut event = json!({
        "type": trigger_kind,
        "config": pl.config,
        "pipeline_id": pl.id,
    });
    if let (Some(obj), Some(extra_obj)) = (event.as_object_mut(), extra_event.and_then(|v| v.as_object().cloned())) {
        for (k, v) in extra_obj {
            obj.insert(k, v);
        }
    }

    let exec = execute_source(hub.clone(), Some(pipeline_id), &src.manifest, &script, &event, opts);
    if let Some(err) = exec.error {
        return hub.store.finish_source_run(
            pipeline_id,
            &run.id,
            FinishSourceRun {
                state: "failed".into(),
                logs: exec.logs,
                error: Some(err),
                ..FinishSourceRun::default()
            },
        );
    }

    let delivery = deliver_batch(
        hub,
        &pl,
        &run.id,
        exec.emitted,
        exec.deleted_ids,
        exec.logs,
    )?;
    hub.store.finish_source_run(pipeline_id, &run.id, delivery)
}

/// Dry-run preview: runs the Source plugin with `type: "preview"` and `limit`,
/// suppresses state updates, and returns emitted items without writing to the ledger.
pub fn preview_pipeline_sync(
    hub: &Arc<Hub>,
    pipeline_id: &str,
    limit: usize,
) -> Result<Value> {
    let pl = hub.store.pipeline(pipeline_id)?;
    let src = hub.store.source(&pl.source_id)?;
    let trigger = src
        .manifest
        .triggers
        .first()
        .ok_or_else(|| Error::FailedPrecondition("source has no triggers".into()))?;
    let script_bytes = hub.store.source_file(&src.id, trigger.handler_file())?;
    let script = String::from_utf8(script_bytes)
        .map_err(|_| Error::invalid("source handler is not valid UTF-8"))?;

    let event = json!({
        "type": "preview",
        "limit": limit.clamp(1, 25),
        "config": pl.config,
        "pipeline_id": pl.id,
    });
    let exec = execute_source(
        hub.clone(),
        Some(pipeline_id),
        &src.manifest,
        &script,
        &event,
        SourceRunOptions {
            preview: true,
            ..SourceRunOptions::default()
        },
    );
    Ok(json!({
        "items": exec.emitted.into_iter().take(limit.clamp(1, 25)).collect::<Vec<_>>(),
        "deleted_ids": exec.deleted_ids,
        "logs": exec.logs,
        "error": exec.error,
    }))
}

/// Replays all `status == "failed"` items in `ingested_items` into the target
/// app's `intake` handler without re-calling the external API.
pub fn retry_failed_sync(hub: &Arc<Hub>, pipeline_id: &str) -> Result<homestead_core::SourceRun> {
    if !hub.pipelines.try_acquire(pipeline_id) {
        return Err(Error::FailedPrecondition(
            "this pipeline is already running".into(),
        ));
    }
    let _guard = InFlightGuard {
        hub: hub.clone(),
        pipeline_id: pipeline_id.to_string(),
    };
    let pl = hub.store.pipeline(pipeline_id)?;
    let failed = hub.store.list_ingested_items(pipeline_id, Some("failed"), 200)?;
    let items: Vec<IngestItem> = failed.into_iter().filter_map(|r| r.last_item).collect();
    let run = hub.store.start_source_run(pipeline_id, "retry")?;
    let delivery = deliver_batch(hub, &pl, &run.id, items, vec![], vec![])?;
    hub.store.finish_source_run(pipeline_id, &run.id, delivery)
}

/// Delivers a batch of `IngestItem`s and deletions through preprocessing, the
/// Hub Pipeline Ledger, and the target app's `intake` handler.
pub fn deliver_batch(
    hub: &Arc<Hub>,
    pl: &homestead_core::Pipeline,
    run_id: &str,
    items: Vec<IngestItem>,
    deleted_ids: Vec<String>,
    mut logs: Vec<String>,
) -> Result<FinishSourceRun> {
    let mut imported = 0i64;
    let mut updated = 0i64;
    let mut skipped = 0i64;
    let mut deleted = 0i64;
    let mut failed = 0i64;
    let mut created_records: Vec<String> = Vec::new();
    let mut last_error: Option<String> = None;

    for mut item in items {
        let content_hash = item.compute_content_hash();
        let existing = hub.store.ingested_item(&pl.id, &item.external_id)?;
        if let Some(ref prev) = existing {
            if prev.status == "delivered" && prev.content_hash == content_hash {
                skipped += 1;
                continue;
            }
        }

        // Hub-side blob preprocessing before delivery (Task 21)
        for b in &mut item.blobs {
            if let Ok(derived) = preprocess::inspect_blob(&hub.store, &b.blob, false) {
                if b.extracted_text.is_none() {
                    b.extracted_text = derived.extracted_text;
                }
                if b.thumbnail_blob.is_none() {
                    b.thumbnail_blob = derived.thumbnail_blob;
                }
                if b.normalized_image_blob.is_none() {
                    b.normalized_image_blob = derived.normalized_image_blob;
                }
                if b.page_count.is_none() {
                    b.page_count = derived.page_count;
                }
            }
        }

        let is_update = existing
            .as_ref()
            .is_some_and(|e| !e.records.is_empty() && e.status == "delivered");
        let existing_records = existing
            .as_ref()
            .map(|e| e.records.clone())
            .unwrap_or_default();
        let event_type = if is_update {
            "ingest.update"
        } else {
            "ingest.create"
        };

        let intake_event = json!({
            "type": event_type,
            "item": item,
            "pipeline": {
                "id": pl.id,
                "display_name": pl.display_name,
                "source_id": pl.source_id,
                "defaults": pl.defaults,
            },
            "existing_records": existing_records,
        });

        match runtime::run_handler(
            hub,
            &pl.target_app_id,
            &pl.intake_handler_id,
            intake_event,
        ) {
            Ok(app_run) if app_run.status == "succeeded" => {
                let mut records = extract_returned_records(app_run.result.as_ref());
                if records.is_empty() && is_update {
                    records = existing_records;
                }
                if !is_update {
                    created_records.extend(records.iter().cloned());
                    imported += 1;
                } else {
                    updated += 1;
                }
                hub.store.upsert_ingested_item(
                    &pl.id,
                    &item.external_id,
                    &content_hash,
                    &item.kind,
                    "delivered",
                    &records,
                    Some(&item),
                    Some(run_id),
                    None,
                )?;
            }
            Ok(app_run) => {
                let msg = app_run
                    .error
                    .unwrap_or_else(|| "intake handler returned error".into());
                failed += 1;
                last_error = Some(msg.clone());
                logs.push(format!("intake failed for {}: {msg}", item.external_id));
                hub.store.upsert_ingested_item(
                    &pl.id,
                    &item.external_id,
                    &content_hash,
                    &item.kind,
                    "failed",
                    &existing_records,
                    Some(&item),
                    Some(run_id),
                    Some(&msg),
                )?;
            }
            Err(e) => {
                let msg = e.to_string();
                failed += 1;
                last_error = Some(msg.clone());
                logs.push(format!("intake error for {}: {msg}", item.external_id));
                hub.store.upsert_ingested_item(
                    &pl.id,
                    &item.external_id,
                    &content_hash,
                    &item.kind,
                    "failed",
                    &existing_records,
                    Some(&item),
                    Some(run_id),
                    Some(&msg),
                )?;
            }
        }
    }

    for ext_id in deleted_ids {
        let Some(prev) = hub.store.ingested_item(&pl.id, &ext_id)? else {
            continue;
        };
        if prev.status == "deleted" {
            continue;
        }
        let intake_event = json!({
            "type": "ingest.delete",
            "external_id": ext_id,
            "pipeline": {
                "id": pl.id,
                "display_name": pl.display_name,
                "source_id": pl.source_id,
                "defaults": pl.defaults,
            },
            "existing_records": prev.records,
        });
        match runtime::run_handler(
            hub,
            &pl.target_app_id,
            &pl.intake_handler_id,
            intake_event,
        ) {
            Ok(app_run) if app_run.status == "succeeded" => {
                deleted += 1;
                hub.store.upsert_ingested_item(
                    &pl.id,
                    &ext_id,
                    &prev.content_hash,
                    &prev.kind,
                    "deleted",
                    &prev.records,
                    None,
                    Some(run_id),
                    None,
                )?;
            }
            Ok(app_run) => {
                let msg = app_run.error.unwrap_or_else(|| "delete intake failed".into());
                failed += 1;
                last_error = Some(msg);
            }
            Err(e) => {
                failed += 1;
                last_error = Some(e.to_string());
            }
        }
    }

    let state = if failed == 0 {
        "succeeded"
    } else if imported + updated + deleted > 0 {
        "partial"
    } else {
        "failed"
    };

    Ok(FinishSourceRun {
        state: state.into(),
        imported_count: imported,
        updated_count: updated,
        skipped_count: skipped,
        deleted_count: deleted,
        failed_count: failed,
        logs,
        error: last_error,
        created_records,
    })
}

fn extract_returned_records(output: Option<&Value>) -> Vec<String> {
    let Some(val) = output else {
        return Vec::new();
    };
    let arr = val
        .get("records")
        .or_else(|| val.get("created"))
        .and_then(Value::as_array);
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .filter(|s| s.contains('/'))
        .map(str::to_string)
        .collect()
}

fn select_trigger<'a>(
    triggers: &'a [SourceTrigger],
    trigger_kind: &str,
) -> Result<&'a SourceTrigger> {
    if let Some(t) = triggers.iter().find(|t| t.kind_name() == trigger_kind) {
        return Ok(t);
    }
    if trigger_kind == "manual" {
        if let Some(t) = triggers
            .iter()
            .find(|t| matches!(t, SourceTrigger::Schedule { .. } | SourceTrigger::Watch { .. }))
            .or_else(|| triggers.first())
        {
            return Ok(t);
        }
    }
    Err(Error::FailedPrecondition(format!(
        "source has no trigger matching \"{trigger_kind}\""
    )))
}

// ---------------------------------------------------------------------------
// HTTP Handlers (AEP routes)
// ---------------------------------------------------------------------------

pub async fn list_sources(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let sources = hub.store.list_sources()?;
    ok_json(json!({ "results": sources }))
}

pub async fn get_source(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    if let Some((base, method)) = id.split_once(':') {
        return match method {
            "uninstall" => {
                hub.store.uninstall_source(base)?;
                ok_json(json!({ "uninstalled": format!("sources/{base}") }))
            }
            _ => Err(ApiError(Error::NotFound(format!("unknown method :{method}")))),
        };
    }
    ok_json(hub.store.source(&id)?)
}

pub async fn source_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult {
    who.require_admin()?;
    let (id, method) = id_method
        .split_once(':')
        .ok_or_else(|| ApiError(Error::NotFound(format!("unknown source route {id_method}"))))?;
    match method {
        "uninstall" => {
            hub.store.uninstall_source(id)?;
            ok_json(json!({ "uninstalled": format!("sources/{id}") }))
        }
        "rollback" => {
            let version = body
                .and_then(|Json(v)| v.get("version").and_then(Value::as_str).map(str::to_string))
                .ok_or_else(|| ApiError(Error::invalid("version is required")))?;
            ok_json(hub.store.rollback_source(id, &version)?)
        }
        other => Err(ApiError(Error::NotFound(format!("no method named \"{other}\"")))),
    }
}

pub async fn preview_source_install(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(body): Json<Value>,
) -> ApiResult {
    who.require_admin()?;
    let files = decode_files(&body)?;
    ok_json(hub.store.preview_source_install(&files)?)
}

pub async fn install_source(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(body): Json<Value>,
) -> ApiResult {
    who.require_admin()?;
    let files = decode_files(&body)?;
    let installed = hub.store.install_source(&files, &who.path())?;
    hub.store
        .log_auth(&who.path(), "source.install", &installed.path)?;
    ok_json(installed)
}

pub async fn list_source_examples(Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(json!({ "results": homestead_core::examples::list_source_examples() }))
}

pub async fn install_source_example(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(body): Json<Value>,
) -> ApiResult {
    who.require_admin()?;
    let id = body
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(Error::invalid("id is required")))?;
    let files = homestead_core::examples::source_example_files(id)
        .ok_or_else(|| ApiError(Error::NotFound(format!("built-in source \"{id}\" not found"))))?;
    let installed = hub.store.install_source(&files, &who.path())?;
    hub.store
        .log_auth(&who.path(), "source.install", &installed.path)?;
    ok_json(installed)
}

pub async fn list_pipelines(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let pipelines = hub.store.list_pipelines()?;
    // Also return installed apps with declared intake handlers so the setup wizard can wire them.
    let mut intake_targets = Vec::new();
    if let Ok(manifests) = hub.store.installed_manifests() {
        for m in manifests {
            for h in &m.handlers {
                if let Some(intake) = &h.intake {
                    intake_targets.push(json!({
                        "app_id": m.id,
                        "app_display_name": m.display_name,
                        "handler_id": h.id,
                        "accepts": intake.accepts,
                    }));
                }
            }
        }
    }
    ok_json(json!({
        "results": pipelines,
        "intake_targets": intake_targets,
    }))
}

pub async fn create_pipeline(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Json(req): Json<NewPipeline>,
) -> ApiResult {
    who.require_admin()?;
    let created = hub.store.create_pipeline(req)?;
    hub.store
        .log_auth(&who.path(), "pipeline.create", &created.path)?;
    ok_json(created)
}

pub async fn get_pipeline(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    ok_json(hub.store.pipeline(&id)?)
}

pub async fn update_pipeline(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    who.require_admin()?;
    let patch = UpdatePipeline {
        display_name: body
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::to_string),
        config: body.get("config").cloned(),
        defaults: body.get("defaults").cloned(),
        folder_path: body
            .get("folder_path")
            .map(|v| v.as_str().map(str::to_string)),
        enabled: body.get("enabled").and_then(Value::as_bool),
        schedule_override: body
            .get("schedule_override")
            .map(|v| v.as_str().map(str::to_string)),
    };
    ok_json(hub.store.update_pipeline(&id, patch)?)
}

pub async fn delete_pipeline(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    hub.store.delete_pipeline(&id)?;
    hub.store
        .log_auth(&who.path(), "pipeline.delete", &format!("pipelines/{id}"))?;
    ok_json(json!({ "deleted": format!("pipelines/{id}") }))
}

pub async fn patch_pipeline_secrets(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> ApiResult {
    who.require_admin()?;
    let opt_field = |key: &str| -> Option<Option<String>> {
        body.get(key)
            .map(|v| v.as_str().map(str::to_string))
    };
    let patch = SourceSecretsPatch {
        api_key: opt_field("api_key"),
        basic_username: opt_field("basic_username"),
        basic_password: opt_field("basic_password"),
        oauth_client_id: opt_field("oauth_client_id"),
        oauth_client_secret: opt_field("oauth_client_secret"),
        oauth_access_token: opt_field("oauth_access_token"),
        oauth_refresh_token: opt_field("oauth_refresh_token"),
        oauth_expires_at: body.get("oauth_expires_at").map(|v| v.as_i64()),
        oauth_account_label: opt_field("oauth_account_label"),
    };
    let status = hub.store.update_source_secrets(&id, patch)?;
    ok_json(json!({ "auth_status": status }))
}

pub async fn pipeline_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id_method): Path<String>,
    body: Option<Json<Value>>,
) -> ApiResult {
    who.require_admin()?;
    let (id, method) = id_method
        .split_once(':')
        .ok_or_else(|| ApiError(Error::NotFound(format!("unknown pipeline route {id_method}"))))?;
    match method {
        "startOAuth" => source_oauth::start_oauth(hub, id.to_string()).await,
        "disconnectOAuth" => {
            let status = hub.store.clear_source_oauth(id)?;
            ok_json(json!({ "auth_status": status }))
        }
        "rotateDropKey" => {
            let drop_key = hub.store.rotate_pipeline_drop_key(id)?;
            let origin = hub.origin();
            ok_json(json!({
                "drop_key": drop_key,
                "endpoint": format!("{origin}/v1/ingest/{id}"),
            }))
        }
        "preview" => {
            let limit = body
                .and_then(|Json(v)| v.get("limit").and_then(Value::as_u64))
                .unwrap_or(5) as usize;
            let h = hub.clone();
            let pid = id.to_string();
            let res = tokio::task::spawn_blocking(move || preview_pipeline_sync(&h, &pid, limit))
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(res)
        }
        "sync" => {
            let h = hub.clone();
            let pid = id.to_string();
            let run = tokio::task::spawn_blocking(move || {
                run_pipeline_sync(&h, &pid, "manual", None, SourceRunOptions::default())
            })
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(run)
        }
        "retryFailed" => {
            let h = hub.clone();
            let pid = id.to_string();
            let run = tokio::task::spawn_blocking(move || retry_failed_sync(&h, &pid))
                .await
                .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
            ok_json(run)
        }
        other => Err(ApiError(Error::NotFound(format!("no method named \"{other}\"")))),
    }
}

#[derive(Deserialize)]
pub struct RunsQuery {
    limit: Option<i64>,
}

pub async fn list_pipeline_runs(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    Query(q): Query<RunsQuery>,
) -> ApiResult {
    who.require_admin()?;
    let _ = hub.store.pipeline(&id)?;
    let runs = hub.store.list_source_runs(&id, q.limit.unwrap_or(30))?;
    ok_json(json!({ "results": runs }))
}

pub async fn pipeline_run_action(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path((pipeline_id, run_method)): Path<(String, String)>,
) -> ApiResult {
    who.require_admin()?;
    let (run_id, method) = run_method
        .split_once(':')
        .ok_or_else(|| ApiError(Error::NotFound(format!("unknown run route {run_method}"))))?;
    if method != "undo" {
        return Err(ApiError(Error::NotFound(format!("no method named \"{method}\""))));
    }
    let run = hub.store.source_run(&pipeline_id, run_id)?;
    if run.state == "undone" {
        return Err(ApiError(Error::FailedPrecondition(
            "this import run was already undone".into(),
        )));
    }
    let actor = format!("pipelines/{pipeline_id}/runs/{run_id}:undo");
    let mut deleted_count = 0usize;
    let mut skipped_count = 0usize;
    for path in &run.created_records {
        if let Some((coll, rec_id)) = path.split_once('/') {
            match hub.store.delete(coll, rec_id, None, &actor) {
                Ok(_) => deleted_count += 1,
                Err(_) => skipped_count += 1,
            }
        }
    }
    let updated = hub.store.mark_source_run_undone(&pipeline_id, run_id)?;
    hub.store
        .log_auth(&who.path(), "pipeline.undo", &updated.path)?;
    ok_json(json!({
        "run": updated,
        "deleted": deleted_count,
        "skipped": skipped_count,
    }))
}

#[derive(Deserialize)]
pub struct ItemsQuery {
    status: Option<String>,
    limit: Option<i64>,
}

pub async fn list_pipeline_items(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    Query(q): Query<ItemsQuery>,
) -> ApiResult {
    who.require_admin()?;
    let _ = hub.store.pipeline(&id)?;
    let items = hub
        .store
        .list_ingested_items(&id, q.status.as_deref(), q.limit.unwrap_or(100))?;
    ok_json(json!({ "results": items }))
}

/// `POST /v1/ingest/{pipeline_id}` — write-only Drop Key webhook endpoint (Task 21).
/// Authenticates strictly via `hsd_...` Drop Key; never grants read access.
pub async fn receive_webhook(
    State(hub): State<AppState>,
    Path(pipeline_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    hub.limiter_check(
        &format!("ingest:{pipeline_id}"),
        60,
        Duration::from_secs(60),
    )?;
    let token = headers
        .get("x-homestead-drop-key")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        })
        .map(str::trim)
        .unwrap_or("");
    if !hub.store.verify_pipeline_drop_key(&pipeline_id, token)? {
        return Err(ApiError(Error::Unauthenticated(
            "invalid or missing Drop Key".into(),
        )));
    }

    let pl = hub.store.pipeline(&pipeline_id)?;
    if !pl.enabled {
        return Err(ApiError(Error::FailedPrecondition(
            "this pipeline is paused".into(),
        )));
    }
    let src = hub.store.source(&pl.source_id)?;
    let wh_cap = src.manifest.capabilities.webhook.as_ref().ok_or_else(|| {
        ApiError(Error::FailedPrecondition(
            "this source does not accept webhook drops".into(),
        ))
    })?;
    if body.is_empty() {
        return Err(ApiError(Error::invalid("empty upload body")));
    }
    if body.len() > wh_cap.max_body_bytes {
        return Err(ApiError(Error::invalid(format!(
            "upload exceeds {} byte limit",
            wh_cap.max_body_bytes
        ))));
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_string();
    let file_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let effective_mime = if content_type == "application/octet-stream" {
        file_name
            .as_deref()
            .map(guess_mime_from_name)
            .unwrap_or("application/octet-stream")
            .to_string()
    } else {
        content_type
            .split(';')
            .next()
            .unwrap_or("application/octet-stream")
            .trim()
            .to_string()
    };

    let mut req_headers = serde_json::Map::new();
    for (k, v) in &headers {
        let name = k.as_str().to_ascii_lowercase();
        if name == "authorization" || name == "x-homestead-drop-key" || name == "cookie" {
            continue;
        }
        if let Ok(s) = v.to_str() {
            req_headers.insert(name, Value::String(s.to_string()));
        }
    }

    let actor = format!("sources/{}", src.id);
    let body_json_val = if effective_mime == "application/json" {
        serde_json::from_slice::<Value>(&body).ok()
    } else {
        None
    };
    let blob = hub
        .store
        .put_blob(&body, &effective_mime, "household", &actor)?;

    let request_event = json!({
        "request": {
            "content_type": effective_mime,
            "file_name": file_name,
            "headers": Value::Object(req_headers),
            "body_blob": blob.path,
            "body_sha256": blob.sha256,
            "body_bytes": blob.size_bytes,
            "body_json": body_json_val,
            "received_time": homestead_core::timefmt::now(),
            "unix_ms": SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        }
    });

    let h = hub.clone();
    let pid = pipeline_id.clone();
    let run = tokio::task::spawn_blocking(move || {
        run_pipeline_sync(&h, &pid, "webhook", Some(request_event), SourceRunOptions::default())
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))??;

    ok_json(json!({
        "run_id": run.id,
        "state": run.state,
        "imported": run.imported_count,
        "updated": run.updated_count,
        "skipped": run.skipped_count,
        "failed": run.failed_count,
    }))
}

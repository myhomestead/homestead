//! Unified hybrid search (FTS5 + semantic RRF) and asynchronous system embedding indexer.
//!
//! All search entry points — `GET /v1/search`, `GET /v1/{collection}?search=...`,
//! and MCP `search_records` / `list_records` — share this module so keyword recall,
//! semantic retrieval, CEL filtering, Permissions v2 grants, field redaction, and
//! field projection behave identically across every surface.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use homestead_core::access::RecordVerb;
use homestead_core::search::{
    extract_body, extract_title, project_record_fields, SearchHit, DEFAULT_SEARCH_LIMIT,
    MAX_SEARCH_LIMIT,
};
use homestead_core::{filter, ActorContext, Error, Principal, Resource, Result};
use serde::Serialize;
use serde_json::{Map, Value};
use tokio::sync::Notify;

use crate::ai::{AiService, SandboxAiMode};
use crate::Hub;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchMode {
    Auto,
    Hybrid,
    Fts,
    Semantic,
}

impl SearchMode {
    pub fn parse(raw: Option<&str>) -> Result<Self> {
        match raw.map(str::trim).filter(|s| !s.is_empty()) {
            None => Ok(Self::Auto),
            Some(s) => match s.to_ascii_lowercase().as_str() {
                "auto" => Ok(Self::Auto),
                "hybrid" => Ok(Self::Hybrid),
                "fts" | "keyword" => Ok(Self::Fts),
                "semantic" | "vector" => Ok(Self::Semantic),
                other => Err(Error::invalid(format!(
                    "unsupported search mode \"{other}\"; expected auto, hybrid, fts, or semantic"
                ))),
            },
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    pub collections: Option<Vec<String>>,
    pub filter: Option<String>,
    pub mode: SearchMode,
    pub limit: usize,
    pub fields: Option<Vec<String>>,
    pub recency_boost: bool,
}

impl Default for SearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            collections: None,
            filter: None,
            mode: SearchMode::Auto,
            limit: DEFAULT_SEARCH_LIMIT,
            fields: None,
            recency_boost: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResponse {
    pub results: Vec<SearchHit>,
    pub mode_used: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReindexReport {
    pub fts_indexed: usize,
    pub embeddings_indexed: usize,
    pub embeddings_skipped: usize,
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexRecordOutcome {
    Indexed,
    Unchanged,
    Skipped,
    NotConfigured,
    Failed,
}

/// Coordinates asynchronous embedding generation and startup/settings-change backfill
/// off the synchronous record write path.
pub struct SearchIndexer {
    queue: Mutex<VecDeque<String>>,
    queued_set: Mutex<HashSet<String>>,
    backfill_requested: AtomicBool,
    started: AtomicBool,
    notify: Arc<Notify>,
}

impl Default for SearchIndexer {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchIndexer {
    pub fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
            queued_set: Mutex::new(HashSet::new()),
            backfill_requested: AtomicBool::new(true),
            started: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Enqueues canonical record `path` (top-level or nested) for embedding indexing.
    ///
    /// In deterministic `SandboxAiMode::Stub` (zero network I/O), indexing runs
    /// inline in microseconds so sandbox/test loops never race; for real local or
    /// cloud providers it returns immediately and runs on the background worker.
    pub fn enqueue(&self, hub: &Hub, path: &str) {
        if matches!(hub.sandbox_ai_mode(), SandboxAiMode::Stub) {
            let _ = index_record_now(hub, path, false);
            return;
        }
        if AiService::active_embed_model(hub).is_none() {
            return;
        }
        let key = path.to_string();
        {
            let mut set = self.queued_set.lock().expect("queued_set lock");
            if !set.insert(key.clone()) {
                return;
            }
        }
        {
            let mut q = self.queue.lock().expect("queue lock");
            q.push_back(key);
        }
        self.notify.notify_one();
    }

    /// Requests an asynchronous backfill pass for records missing embeddings for
    /// the active embed model (called on startup and after AI settings updates).
    pub fn request_backfill(&self) {
        self.backfill_requested.store(true, Ordering::Release);
        self.notify.notify_one();
    }

    fn pop_next(&self) -> Option<String> {
        let item = {
            let mut q = self.queue.lock().expect("queue lock");
            q.pop_front()
        };
        if let Some(ref key) = item {
            let mut set = self.queued_set.lock().expect("queued_set lock");
            set.remove(key);
        }
        item
    }

    /// Starts the background indexing loop once per `Hub` instance.
    pub fn start(hub: Arc<Hub>) {
        if hub.search_indexer.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = Arc::downgrade(&hub);
        let notify = Arc::clone(&hub.search_indexer.notify);
        tokio::spawn(async move {
            loop {
                let Some(hub) = weak.upgrade() else {
                    return;
                };
                let mut did_work = false;

                while let Some(path) = hub.search_indexer.pop_next() {
                    did_work = true;
                    let hub_bg = hub.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        index_record_now(&hub_bg, &path, false)
                    })
                    .await;
                }

                if hub
                    .search_indexer
                    .backfill_requested
                    .swap(false, Ordering::AcqRel)
                {
                    if let Some(model_id) = AiService::active_embed_model(&hub) {
                        if let Ok(paths) = hub.store.list_live_record_paths(None) {
                            for path in paths {
                                let already = hub
                                    .store
                                    .record_embedding_hash(&path, &model_id)
                                    .ok()
                                    .flatten()
                                    .is_some();
                                if already {
                                    continue;
                                }
                                did_work = true;
                                let hub_bg = hub.clone();
                                let outcome = tokio::task::spawn_blocking(move || {
                                    index_record_now(&hub_bg, &path, false)
                                })
                                .await
                                .unwrap_or(IndexRecordOutcome::Failed);
                                if matches!(
                                    outcome,
                                    IndexRecordOutcome::NotConfigured | IndexRecordOutcome::Failed
                                ) {
                                    break;
                                }
                            }
                        }
                    }
                }

                drop(hub);
                if !did_work {
                    tokio::select! {
                        _ = notify.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    }
                }
            }
        });
    }
}

/// Synchronously indexes (or refreshes) chunked embeddings for a single record by canonical path.
/// Uses system authority (not caller `ai:use` scope) and short-circuits when `text_hash` matches.
pub fn index_record_now(hub: &Hub, path: &str, force: bool) -> IndexRecordOutcome {
    let Ok(res) = hub.store.get_by_path(path) else {
        return IndexRecordOutcome::Skipped;
    };
    let path = res.path();
    if res.delete_time.is_some() {
        let _ = hub.store.delete_record_embeddings(&path);
        return IndexRecordOutcome::Skipped;
    }
    let Some((text_hash, chunks)) = hub.store.record_embedding_payload(&res) else {
        let _ = hub.store.delete_record_embeddings(&path);
        return IndexRecordOutcome::Skipped;
    };
    let Some(model_id) = AiService::active_embed_model(hub) else {
        return IndexRecordOutcome::NotConfigured;
    };
    if !force {
        if let Ok(Some(existing_hash)) = hub.store.record_embedding_hash(&path, &model_id) {
            if existing_hash == text_hash {
                return IndexRecordOutcome::Unchanged;
            }
        }
    }
    let mut vectors: Vec<Vec<f32>> = Vec::with_capacity(chunks.len());
    let mut resolved_model = model_id;
    for chunk in &chunks {
        match AiService::embed_text_system(hub, chunk) {
            Ok((m, vec)) => {
                resolved_model = m;
                vectors.push(vec);
            }
            Err(_) => return IndexRecordOutcome::Failed,
        }
    }
    if vectors.is_empty() {
        return IndexRecordOutcome::Skipped;
    }
    if hub
        .store
        .replace_record_embeddings(
            &path,
            &res.collection,
            &res.owner,
            &resolved_model,
            &text_hash,
            &vectors,
        )
        .is_ok()
    {
        IndexRecordOutcome::Indexed
    } else {
        IndexRecordOutcome::Failed
    }
}

/// Rebuilds the unified `records_fts` index and (when an embed tier is active)
/// refreshes chunked embeddings across all live records or a single collection.
pub fn reindex(hub: &Hub, collection: Option<&str>, force: bool) -> Result<ReindexReport> {
    if let Some(c) = collection {
        hub.store.collection(c)?;
    }
    let fts_indexed = hub.store.rebuild_fts(collection)?;
    let model_id = AiService::active_embed_model(hub);
    let mut embeddings_indexed = 0usize;
    let mut embeddings_skipped = 0usize;
    if model_id.is_some() {
        let paths = hub.store.list_live_record_paths(collection)?;
        for path in paths {
            match index_record_now(hub, &path, force) {
                IndexRecordOutcome::Indexed => embeddings_indexed += 1,
                IndexRecordOutcome::Unchanged | IndexRecordOutcome::Skipped => {
                    embeddings_skipped += 1;
                }
                IndexRecordOutcome::NotConfigured | IndexRecordOutcome::Failed => {
                    embeddings_skipped += 1;
                }
            }
        }
    }
    Ok(ReindexReport {
        fts_indexed,
        embeddings_indexed,
        embeddings_skipped,
        model_id,
    })
}

fn recency_bonus(update_time: &str) -> f64 {
    let Ok(dt) = DateTime::parse_from_rfc3339(update_time) else {
        return 0.0;
    };
    let age_secs = (Utc::now() - dt.with_timezone(&Utc)).num_seconds().max(0) as f64;
    let age_days = age_secs / 86_400.0;
    // Mild boost (max +0.08) that smoothly halves every 14 days so relevance still leads.
    0.08 / (1.0 + (age_days / 14.0))
}

fn resolve_allowed_collections(
    hub: &Hub,
    who: &Principal,
    actor: &ActorContext,
    requested: Option<&[String]>,
    cel_filter: Option<&str>,
) -> Result<Vec<String>> {
    let all = hub.store.collections()?;
    let req_set: Option<HashSet<&str>> = requested.map(|cs| cs.iter().map(String::as_str).collect());
    let mut allowed = Vec::new();
    for coll in all {
        if !req_set
            .as_ref()
            .is_none_or(|set| set.contains(coll.name.as_str()))
        {
            continue;
        }
        if matches!(
            hub.store.list_visibility_filter_with_actor(
                who,
                Some(actor),
                &coll.name,
                &coll.name,
            ),
            Ok(homestead_core::VisibilityFilter::None)
        ) {
            continue;
        }
        if let Some(f_raw) = cel_filter.map(str::trim).filter(|s| !s.is_empty()) {
            hub.store
                .check_filter_redaction_for_actor(&coll.name, actor, f_raw)?;
        }
        allowed.push(coll.name);
    }
    Ok(allowed)
}

/// Runs the unified FTS5 + cross-collection semantic RRF search pipeline with full
/// Permissions v2 authorization, CEL filtering, field redaction, and optional field projection.
pub fn execute_search(
    hub: &Hub,
    who: &Principal,
    actor_override: Option<&ActorContext>,
    req: SearchRequest,
) -> Result<SearchResponse> {
    let query = req.query.trim();
    if query.is_empty() {
        return Ok(SearchResponse {
            results: Vec::new(),
            mode_used: match req.mode {
                SearchMode::Semantic => "semantic",
                _ => "fts",
            }
            .into(),
        });
    }
    let cel_filter = req.filter.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let parsed_filter = match cel_filter {
        Some(f) => filter::parse(f)?,
        None => None,
    };
    let limit = req.limit.clamp(1, MAX_SEARCH_LIMIT);

    let owned_actor;
    let actor = match actor_override {
        Some(a) => a,
        None => {
            owned_actor = hub.store.actor_context(who)?;
            &owned_actor
        }
    };

    let allowed_collections = resolve_allowed_collections(
        hub,
        who,
        actor,
        req.collections.as_deref(),
        cel_filter,
    )?;
    if allowed_collections.is_empty() {
        return Ok(SearchResponse {
            results: Vec::new(),
            mode_used: match req.mode {
                SearchMode::Semantic => "semantic",
                _ => "fts",
            }
            .into(),
        });
    }

    let fetch_limit = (limit * 4).clamp(limit, 200);
    let fts_hits: Vec<SearchHit> = if req.mode == SearchMode::Semantic {
        Vec::new()
    } else {
        hub.store.search_with_actor_filtered(
            who,
            Some(actor),
            query,
            Some(&allowed_collections),
            cel_filter,
            fetch_limit,
        )?
    };

    let mut semantic_hits: Vec<(String, f32, Resource)> = Vec::new();
    let mut semantic_ran = false;

    if req.mode != SearchMode::Fts {
        if let Ok((model_id, qvec)) = AiService::embed_text_for_search(hub, who, query) {
            if let Ok(raw_sem) = hub.store.semantic_search_collections(
                &allowed_collections,
                &model_id,
                &qvec,
                fetch_limit,
            ) {
                semantic_ran = true;
                for (path, sim) in raw_sem {
                    let Ok(rec) = hub.store.get_by_path(&path) else {
                        continue;
                    };
                    if rec.delete_time.is_some() {
                        continue;
                    }
                    let c = rec.collection.clone();
                    let allowed = hub
                        .store
                        .authorize_record_with_actor(who, Some(actor), &c, &c, &rec, RecordVerb::Read)
                        .unwrap_or(false);
                    if !allowed {
                        continue;
                    }
                    let redacted = hub
                        .store
                        .redact_resource_for_actor(who, Some(actor), &c, &rec)
                        .unwrap_or(rec);
                    if let Some(ref expr) = parsed_filter {
                        let json_doc = redacted.to_json();
                        if !filter::eval(expr, &json_doc) {
                            continue;
                        }
                    }
                    semantic_hits.push((path, sim, redacted));
                }
            }
        }
    }

    let mode_used = if req.mode == SearchMode::Semantic {
        "semantic"
    } else if req.mode == SearchMode::Fts
        || !semantic_ran
        || (semantic_hits.is_empty() && req.mode == SearchMode::Auto)
    {
        "fts"
    } else {
        "hybrid"
    };

    let mut final_hits: Vec<SearchHit> = if semantic_ran && !semantic_hits.is_empty() {
        let fts_paths: Vec<String> = fts_hits.iter().map(|h| h.path.clone()).collect();
        let sem_paths: Vec<String> = semantic_hits.iter().map(|(p, _, _)| p.clone()).collect();
        let fused = homestead_core::store::rrf_fuse_scored(&fts_paths, &sem_paths);

        let mut fts_by_path: HashMap<String, SearchHit> = fts_hits
            .into_iter()
            .map(|h| (h.path.clone(), h))
            .collect();
        let mut sem_by_path: HashMap<String, (f32, Resource)> = semantic_hits
            .into_iter()
            .map(|(p, sim, r)| (p, (sim, r)))
            .collect();

        let mut out = Vec::with_capacity(fused.len().min(limit));
        for (path, score, source) in fused {
            if let Some(mut hit) = fts_by_path.remove(&path) {
                hit.score = score;
                hit.match_source = source.to_string();
                if let Some((_, rec)) = sem_by_path.remove(&path) {
                    if let Some(ref proj) = req.fields {
                        if !proj.is_empty() {
                            hit.fields = Some(project_record_fields(&rec, proj));
                        }
                    }
                }
                out.push(hit);
            } else if let Some((sim, rec)) = sem_by_path.remove(&path) {
                let title = extract_title(&rec.id, &rec.data);
                let body = extract_body(&rec.data);
                let snippet: String = body.chars().take(180).collect();
                let fields_map: Option<Map<String, Value>> = req
                    .fields
                    .as_ref()
                    .filter(|f| !f.is_empty())
                    .map(|proj| project_record_fields(&rec, proj));
                out.push(SearchHit {
                    path: rec.path(),
                    collection: rec.collection,
                    id: rec.id,
                    owner: rec.owner,
                    title,
                    snippet,
                    rank: -(sim as f64),
                    score,
                    match_source: source.to_string(),
                    update_time: rec.update_time,
                    fields: fields_map,
                });
            }
        }
        out
    } else {
        fts_hits
    };

    if req.recency_boost {
        for hit in &mut final_hits {
            hit.score = (hit.score + recency_bonus(&hit.update_time)).min(1.0);
        }
        final_hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.update_time.cmp(&a.update_time))
                .then_with(|| a.path.cmp(&b.path))
        });
    }

    final_hits.truncate(limit);

    // Populate optional `fields` projection for any hits that didn't already hydrate `Resource`.
    if let Some(ref proj) = req.fields {
        if !proj.is_empty() {
            for hit in &mut final_hits {
                if hit.fields.is_some() {
                    continue;
                }
                if let Ok(rec) = hub.store.get_by_path(&hit.path) {
                    let redacted = hub
                        .store
                        .redact_resource_for_actor(who, Some(actor), &hit.collection, &rec)
                        .unwrap_or(rec);
                    hit.fields = Some(project_record_fields(&redacted, proj));
                }
            }
        }
    }

    Ok(SearchResponse {
        results: final_hits,
        mode_used: mode_used.into(),
    })
}

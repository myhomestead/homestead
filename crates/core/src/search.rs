//! Unified full-text search (FTS5) and text/chunk extraction across dynamic collections.
//!
//! `records_fts` is the single FTS5 virtual table kept synchronized transactionally
//! whenever records are created, updated, soft-deleted, undeleted, or purged.
//! Queries always enforce Permissions v2 collection/row visibility, optional AEP-160
//! CEL filters, and field-level read redaction so unauthorized or hidden fields never
//! leak through search hits or snippets.

use std::collections::{HashMap, HashSet};

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::auth::Principal;
use crate::filter;
use crate::policy::{ActorContext, CompiledCollectionPolicy};
use crate::schema::Collection;
use crate::store::{Resource, Store};
use crate::{Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE VIRTUAL TABLE IF NOT EXISTS records_fts USING fts5(
    path UNINDEXED,
    collection UNINDEXED,
    owner UNINDEXED,
    title,
    body,
    tokenize = 'porter unicode61'
);
"#;

pub const DEFAULT_SEARCH_LIMIT: usize = 25;
pub const MAX_SEARCH_LIMIT: usize = 100;
pub const MAX_BODY_CHARS: usize = 128_000;
pub const EMBED_CHUNK_CHARS: usize = 2_400;
pub const EMBED_CHUNK_OVERLAP: usize = 300;
pub const MAX_EMBED_CHUNKS: usize = 16;

const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "did", "do", "does", "for", "from", "had",
    "has", "have", "how", "i", "in", "is", "it", "my", "of", "on", "or", "our", "that", "the",
    "their", "this", "to", "was", "we", "were", "what", "when", "where", "which", "who", "why",
    "with", "you", "your",
];

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub collection: String,
    pub id: String,
    pub owner: String,
    pub title: String,
    pub snippet: String,
    pub rank: f64,
    pub score: f64,
    pub match_source: String,
    pub update_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Map<String, Value>>,
}

/// Structured FTS5 query plan with a strict (`AND`) expression and an optional
/// relaxed (`OR`) fallback for natural-language multi-term queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtsQueryPlan {
    pub strict: String,
    pub relaxed: Option<String>,
    /// Lowercased terms/phrases used for post-redaction verification.
    pub terms: Vec<String>,
}

/// Picks the best human-readable title from a record's fields.
pub fn extract_title(id: &str, data: &Map<String, Value>) -> String {
    extract_title_filtered(id, data, &HashSet::new())
}

/// Picks the best human-readable title while skipping excluded fields.
pub fn extract_title_filtered(
    id: &str,
    data: &Map<String, Value>,
    excluded: &HashSet<String>,
) -> String {
    for key in [
        "title",
        "name",
        "item",
        "display_name",
        "merchant_or_org",
        "merchant",
        "store",
        "file_name",
        "summary",
        "description",
    ] {
        if excluded.contains(key) {
            continue;
        }
        if let Some(s) = data.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(200).collect();
            }
        }
    }
    id.to_string()
}

/// Top-level fields explicitly opted out of search indexing (`searchable: false`).
pub fn excluded_fts_fields(collection: Option<&Collection>) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(c) = collection {
        for f in &c.fields {
            if f.searchable == Some(false) {
                out.insert(f.name.clone());
            }
        }
    }
    out
}

/// Top-level fields excluded from shared embedding vectors: both `searchable: false`
/// fields and any field guarded by a `policy.fields.<name>.read` rule so embeddings
/// can never leak redacted fields via semantic similarity.
pub fn excluded_embedding_fields(collection: Option<&Collection>) -> HashSet<String> {
    let mut out = excluded_fts_fields(collection);
    if let Some(c) = collection {
        if let Some(policy) = &c.policy {
            for (name, fp) in &policy.fields {
                if fp.read.is_some() {
                    out.insert(name.clone());
                }
            }
        }
    }
    out
}

/// Flattens a record's JSON object into searchable plain text.
pub fn extract_body(data: &Map<String, Value>) -> String {
    extract_body_filtered(data, &HashSet::new())
}

/// Flattens a record's JSON object into searchable plain text, skipping excluded top-level keys.
pub fn extract_body_filtered(data: &Map<String, Value>, excluded: &HashSet<String>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut len = 0usize;
    for (k, v) in data {
        if is_envelope_key(k) || excluded.contains(k) {
            continue;
        }
        collect_value_text(v, &mut parts, &mut len, MAX_BODY_CHARS);
        if len >= MAX_BODY_CHARS {
            break;
        }
    }
    parts.join(" ")
}

fn is_envelope_key(k: &str) -> bool {
    matches!(
        k,
        "path" | "id" | "owner" | "created_by" | "create_time" | "update_time" | "delete_time" | "etag"
    )
}

fn collect_value_text(value: &Value, out: &mut Vec<String>, len: &mut usize, max_chars: usize) {
    if *len >= max_chars {
        return;
    }
    match value {
        Value::Null | Value::Bool(_) => {}
        Value::Number(n) => {
            let s = n.to_string();
            *len += s.len() + 1;
            out.push(s);
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.starts_with("blobs/") {
                return;
            }
            let remaining = max_chars.saturating_sub(*len);
            if remaining == 0 {
                return;
            }
            let piece: String = trimmed.chars().take(remaining).collect();
            *len += piece.len() + 1;
            out.push(piece);
        }
        Value::Array(items) => {
            for item in items {
                collect_value_text(item, out, len, max_chars);
                if *len >= max_chars {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if is_envelope_key(k) {
                    continue;
                }
                collect_value_text(v, out, len, max_chars);
                if *len >= max_chars {
                    break;
                }
            }
        }
    }
}

/// Extracts up to 8 unique referenced `blobs/{id}` IDs from non-excluded record fields.
pub fn extract_blob_ids_filtered(data: &Map<String, Value>, excluded: &HashSet<String>) -> Vec<String> {
    fn walk(val: &Value, seen: &mut HashSet<String>, out: &mut Vec<String>) {
        if out.len() >= 8 {
            return;
        }
        match val {
            Value::String(s) => {
                if let Some(id) = s.trim().strip_prefix("blobs/") {
                    if !id.is_empty() && !id.contains('/') && seen.insert(id.to_string()) {
                        out.push(id.to_string());
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, seen, out);
                    if out.len() >= 8 {
                        break;
                    }
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    if is_envelope_key(k) {
                        continue;
                    }
                    walk(v, seen, out);
                    if out.len() >= 8 {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (k, v) in data {
        if is_envelope_key(k) || excluded.contains(k) {
            continue;
        }
        walk(v, &mut seen, &mut out);
        if out.len() >= 8 {
            break;
        }
    }
    out
}

pub(crate) fn fetch_blob_texts_conn(conn: &Connection, blob_ids: &[String]) -> Vec<String> {
    if blob_ids.is_empty() {
        return Vec::new();
    }
    let marks = vec!["?"; blob_ids.len()].join(", ");
    let sql = format!(
        "SELECT d.extracted_text
         FROM blobs b
         JOIN blob_derived d ON d.sha256 = b.sha256
         WHERE b.id IN ({marks})
           AND d.extracted_text IS NOT NULL
           AND d.extracted_text != ''"
    );
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let params: Vec<SqlValue> = blob_ids.iter().cloned().map(SqlValue::Text).collect();
    let Ok(rows) = stmt.query_map(params_from_iter(params), |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits long text into overlapping character-bounded chunks for embedding generation.
pub fn chunk_text(text: &str, max_chars: usize, overlap: usize, max_chunks: usize) -> Vec<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || max_chars == 0 || max_chunks == 0 {
        return Vec::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_chars {
        return vec![trimmed.to_string()];
    }
    let effective_overlap = overlap.min(max_chars / 2);
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < chars.len() && chunks.len() < max_chunks {
        let hard_end = (start + max_chars).min(chars.len());
        let mut end = hard_end;
        if hard_end < chars.len() {
            // Prefer breaking on paragraph, line, sentence, or word boundary near the end.
            let min_break = start + (max_chars * 2 / 3);
            let slice = &chars[min_break..hard_end];
            if let Some(pos) = slice.iter().rposition(|&c| c == '\n') {
                end = min_break + pos + 1;
            } else if let Some(pos) = slice.windows(2).rposition(|w| w[0] == '.' && w[1].is_whitespace()) {
                end = min_break + pos + 1;
            } else if let Some(pos) = slice.iter().rposition(|c| c.is_whitespace()) {
                end = min_break + pos + 1;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        let piece = piece.trim();
        if !piece.is_empty() {
            chunks.push(piece.to_string());
        }
        if end >= chars.len() {
            break;
        }
        let next_start = end.saturating_sub(effective_overlap);
        start = if next_start <= start { end } else { next_start };
    }
    chunks
}

/// Extracts schema-generic, redaction-safe embedding chunks plus a content SHA-256 hash.
pub fn extract_embedding_payload(
    res: &Resource,
    collection: Option<&Collection>,
    blob_texts: &[String],
) -> Option<(String, Vec<String>)> {
    let excluded = excluded_embedding_fields(collection);
    let mut sections: Vec<String> = Vec::new();
    let title = extract_title_filtered(&res.id, &res.data, &excluded);
    if !title.is_empty() && title != res.id {
        sections.push(title);
    }
    let body = extract_body_filtered(&res.data, &excluded);
    if !body.is_empty() {
        sections.push(body);
    }
    for bt in blob_texts {
        let t = bt.trim();
        if !t.is_empty() {
            sections.push(t.to_string());
        }
    }
    let combined = sections.join("\n\n");
    let combined = combined.trim();
    if combined.is_empty() {
        return None;
    }
    let chunks = chunk_text(
        combined,
        EMBED_CHUNK_CHARS,
        EMBED_CHUNK_OVERLAP,
        MAX_EMBED_CHUNKS,
    );
    if chunks.is_empty() {
        return None;
    }
    let digest = Sha256::digest(combined.as_bytes());
    let hash: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Some((hash, chunks))
}

/// Projects selected fields from a (already-redacted) record for compact agent responses.
pub fn project_record_fields(res: &Resource, fields: &[String]) -> Map<String, Value> {
    let full = res.to_json();
    let Some(obj) = full.as_object() else {
        return Map::new();
    };
    let mut out = Map::new();
    for field in fields {
        let key = field.trim();
        if key.is_empty() {
            continue;
        }
        if let Some(val) = obj.get(key) {
            out.insert(key.to_string(), val.clone());
        }
    }
    out
}

/// Updates or removes a single record in `records_fts`, honoring `searchable: false`
/// and incorporating any cached `blob_derived.extracted_text` for referenced blobs.
pub(crate) fn sync_record_conn(conn: &Connection, res: &Resource) -> Result<()> {
    let path = res.path();
    conn.execute("DELETE FROM records_fts WHERE path = ?1", params![path])?;
    if res.delete_time.is_some() {
        return Ok(());
    }
    let coll = crate::store::collection_for_conn(conn, &res.collection).ok();
    let excluded = excluded_fts_fields(coll.as_ref());
    let title = extract_title_filtered(&res.id, &res.data, &excluded);
    let mut body = extract_body_filtered(&res.data, &excluded);
    let blob_ids = extract_blob_ids_filtered(&res.data, &excluded);
    if !blob_ids.is_empty() && body.len() < MAX_BODY_CHARS {
        let blob_texts = fetch_blob_texts_conn(conn, &blob_ids);
        for bt in blob_texts {
            let remaining = MAX_BODY_CHARS.saturating_sub(body.len());
            if remaining == 0 {
                break;
            }
            if !body.is_empty() {
                body.push(' ');
            }
            body.extend(bt.chars().take(remaining));
        }
    }
    conn.execute(
        "INSERT INTO records_fts (path, collection, owner, title, body)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![path, res.collection, res.owner, title, body],
    )?;
    Ok(())
}

/// Removes all FTS rows for a purged collection.
pub(crate) fn remove_collection_conn(conn: &Connection, collection: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM records_fts WHERE collection = ?1",
        params![collection],
    )?;
    Ok(())
}

/// Backfills `records_fts` when opening an existing database that was created
/// before FTS5 search existed (or after restoring an older backup).
pub(crate) fn backfill_if_empty_conn(conn: &Connection) -> Result<()> {
    let fts_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM records_fts", [], |r| r.get(0))?;
    if fts_count > 0 {
        return Ok(());
    }
    let live_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM records WHERE delete_time IS NULL",
        [],
        |r| r.get(0),
    )?;
    if live_count == 0 {
        return Ok(());
    }
    rebuild_fts_conn(conn, None)?;
    Ok(())
}

pub(crate) fn rebuild_fts_conn(conn: &Connection, collection: Option<&str>) -> Result<usize> {
    if let Some(c) = collection {
        conn.execute("DELETE FROM records_fts WHERE collection = ?1", params![c])?;
    } else {
        conn.execute("DELETE FROM records_fts", [])?;
    }
    let rows: Vec<Resource> = if let Some(c) = collection {
        let mut stmt = conn.prepare(
            "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
             FROM records WHERE collection = ?1 AND delete_time IS NULL",
        )?;
        let out = stmt
            .query_map(params![c], crate::store::row_to_resource_pub)?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        out
    } else {
        let mut stmt = conn.prepare(
            "SELECT collection, parent, id, owner, data, revision, create_time, update_time, delete_time, created_by
             FROM records WHERE delete_time IS NULL",
        )?;
        let out = stmt
            .query_map([], crate::store::row_to_resource_pub)?
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .collect::<Result<Vec<_>>>()?;
        out
    };
    let mut count = 0usize;
    for res in &rows {
        sync_record_conn(conn, res)?;
        count += 1;
    }
    Ok(count)
}

fn is_stop_word(token: &str) -> bool {
    STOP_WORDS.binary_search(&token).is_ok()
}

/// Parses arbitrary user or agent query text into a safe FTS5 query plan with:
/// - Quoted `"exact phrases"` preserved intact
/// - Consistent alphanumeric + underscore tokenization (`auth_v2` stays intact)
/// - Stop-word filtering (only when at least one content term remains)
/// - Strict (`AND`) expression + relaxed (`OR`) fallback for natural-language recall
pub fn parse_fts_query(raw: &str) -> Option<FtsQueryPlan> {
    let mut phrases: Vec<String> = Vec::new();
    let mut unquoted = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut phrase = String::new();
            let mut closed = false;
            for c in chars.by_ref() {
                if c == '"' {
                    closed = true;
                    break;
                }
                phrase.push(c);
            }
            if closed {
                let words: Vec<String> = phrase
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_ascii_lowercase)
                    .collect();
                if words.len() >= 2 {
                    phrases.push(words.join(" "));
                } else if let Some(single) = words.into_iter().next() {
                    unquoted.push(' ');
                    unquoted.push_str(&single);
                }
            } else {
                unquoted.push(' ');
                unquoted.push_str(&phrase);
            }
        } else {
            unquoted.push(ch);
        }
    }

    let raw_words: Vec<String> = unquoted
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();

    let non_stop: Vec<String> = raw_words
        .iter()
        .filter(|w| !is_stop_word(w))
        .cloned()
        .collect();

    let words = if !non_stop.is_empty() || !phrases.is_empty() {
        non_stop
    } else {
        raw_words
    };

    let mut fts_parts: Vec<String> = Vec::new();
    let mut terms: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for p in phrases {
        if fts_parts.len() >= 16 {
            break;
        }
        if seen.insert(p.clone()) {
            fts_parts.push(format!("\"{p}\""));
            terms.push(p);
        }
    }
    for w in words {
        if fts_parts.len() >= 16 {
            break;
        }
        if seen.insert(w.clone()) {
            fts_parts.push(format!("\"{w}\"*"));
            terms.push(w);
        }
    }

    if fts_parts.is_empty() {
        return None;
    }
    let strict = fts_parts.join(" AND ");
    let relaxed = if fts_parts.len() > 1 {
        Some(fts_parts.join(" OR "))
    } else {
        None
    };
    Some(FtsQueryPlan {
        strict,
        relaxed,
        terms,
    })
}

/// Converts arbitrary user input into a safe strict (`AND`) FTS5 MATCH expression.
pub fn build_fts_query(raw: &str) -> Option<String> {
    parse_fts_query(raw).map(|p| p.strict)
}

/// Lightweight Porter-like stem root for post-redaction FTS verification so
/// stemmed FTS5 hits (e.g. "running" matching "run") pass redaction re-checks
/// while redacted secret values (e.g. "9942") still fail closed.
fn rough_stem(word: &str) -> &str {
    if word.len() <= 4 {
        return word;
    }
    for suffix in ["ing", "ied", "ies", "ed", "es", "s"] {
        if let Some(stem) = word.strip_suffix(suffix) {
            if stem.len() >= 3 {
                // Handle doubled consonant like "running" -> "runn" -> "run".
                let bytes = stem.as_bytes();
                if suffix == "ing"
                    && bytes.len() >= 4
                    && bytes[bytes.len() - 1] == bytes[bytes.len() - 2]
                {
                    return &stem[..stem.len() - 1];
                }
                return stem;
            }
        }
    }
    word
}

fn visible_term_matches(hay_words: &[String], hay_full: &str, term: &str) -> bool {
    if term.contains(' ') {
        return hay_full.contains(term);
    }
    let stem = rough_stem(term);
    hay_words.iter().any(|w| {
        w.starts_with(term) || (stem.len() >= 3 && (w.starts_with(stem) || rough_stem(w) == stem))
    })
}

/// Verifies whether `visible_text` still matches `plan` after field redaction.
/// `require_all` is `true` for strict `AND` hits and `false` for relaxed `OR` hits.
pub fn visible_text_matches_plan(visible_text: &str, plan: &FtsQueryPlan, require_all: bool) -> bool {
    let lower = visible_text.to_ascii_lowercase();
    let words: Vec<String> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect();
    if require_all {
        plan.terms
            .iter()
            .all(|t| visible_term_matches(&words, &lower, t))
    } else {
        plan.terms
            .iter()
            .any(|t| visible_term_matches(&words, &lower, t))
    }
}

/// Normalizes SQLite FTS5 BM25 rank (more negative = better) into `(0.0, 1.0]`.
pub fn normalize_bm25(rank: f64) -> f64 {
    let mag = (-rank).max(0.0);
    // Monotonic mapping in (0, 1]: stronger BM25 magnitude approaches 1.0.
    1.0 - (1.0 / (1.0 + mag + 0.5))
}

impl Store {
    /// Rejects a CEL filter with `PermissionDenied` if it references any field
    /// statically redacted for `actor` on `collection`.
    pub fn check_filter_redaction_for_actor(
        &self,
        collection: &str,
        actor: &ActorContext,
        cel_filter: &str,
    ) -> Result<()> {
        let trimmed = cel_filter.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        if let Some(cp) = self.compiled_policy(collection)? {
            if !cp.fields.is_empty() {
                let redacted = crate::policy::static_redacted_fields(&cp, actor);
                if crate::policy::filter_references_any_field(trimmed, &redacted).is_some() {
                    return Err(Error::PermissionDenied(
                        "cannot filter on a field restricted by read policy".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Rebuilds the unified `records_fts` index for all live records (or one collection).
    pub fn rebuild_fts(&self, collection: Option<&str>) -> Result<usize> {
        let conn = self.conn();
        rebuild_fts_conn(&conn, collection)
    }

    /// Extracts schema-generic, redaction-safe embedding chunks and SHA-256 hash
    /// for a record, including `blob_derived.extracted_text` for referenced blobs.
    pub fn record_embedding_payload(&self, res: &Resource) -> Option<(String, Vec<String>)> {
        let conn = self.conn();
        let coll = crate::store::collection_for_conn(&conn, &res.collection).ok();
        let excluded = excluded_embedding_fields(coll.as_ref());
        let blob_ids = extract_blob_ids_filtered(&res.data, &excluded);
        let blob_texts = fetch_blob_texts_conn(&conn, &blob_ids);
        extract_embedding_payload(res, coll.as_ref(), &blob_texts)
    }

    /// Full-text search across all collections the caller can read.
    pub fn search(
        &self,
        principal: &Principal,
        query: &str,
        collections: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search_with_actor_filtered(principal, None, query, collections, None, limit)
    }

    /// Like [`search`], using a pre-built [`ActorContext`] (e.g., MCP `as_agent_channel()`).
    pub fn search_with_actor(
        &self,
        principal: &Principal,
        actor_override: Option<&ActorContext>,
        query: &str,
        collections: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search_with_actor_filtered(principal, actor_override, query, collections, None, limit)
    }

    /// Full-text search with optional AEP-160 CEL `filter` and strict-AND -> relaxed-OR fallback.
    pub fn search_with_actor_filtered(
        &self,
        principal: &Principal,
        actor_override: Option<&ActorContext>,
        query: &str,
        collections: Option<&[String]>,
        cel_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let Some(plan) = parse_fts_query(query) else {
            return Ok(Vec::new());
        };
        let parsed_filter = match cel_filter.map(str::trim).filter(|s| !s.is_empty()) {
            Some(f) => filter::parse(f)?,
            None => None,
        };
        let limit = limit.clamp(1, MAX_SEARCH_LIMIT);

        let all_collections: Vec<Collection> = self.collections()?;
        let requested: Option<HashSet<&str>> =
            collections.map(|cs| cs.iter().map(String::as_str).collect());

        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(principal)?;
                &owned_actor
            }
        };

        let mut allowed_collections: Vec<String> = Vec::new();
        let mut compiled_policies: HashMap<String, Option<std::sync::Arc<CompiledCollectionPolicy>>> =
            HashMap::new();
        for coll in all_collections {
            if !requested
                .as_ref()
                .is_none_or(|set| set.contains(coll.name.as_str()))
            {
                continue;
            }
            if matches!(
                self.list_visibility_filter_with_actor(
                    principal,
                    Some(actor),
                    &coll.name,
                    &coll.name,
                ),
                Ok(crate::access::VisibilityFilter::None)
            ) {
                continue;
            }
            let compiled = self.compiled_policy(&coll.name)?;
            // Side-channel protection: reject CEL filter referencing statically redacted fields.
            if let (Some(f_raw), Some(cp)) = (
                cel_filter.map(str::trim).filter(|s| !s.is_empty()),
                compiled.as_deref(),
            ) {
                if !cp.fields.is_empty() {
                    let redacted = crate::policy::static_redacted_fields(cp, actor);
                    if crate::policy::filter_references_any_field(f_raw, &redacted).is_some() {
                        return Err(Error::PermissionDenied(
                            "cannot filter on a field restricted by read policy".into(),
                        ));
                    }
                }
            }
            compiled_policies.insert(coll.name.clone(), compiled);
            allowed_collections.push(coll.name);
        }
        if allowed_collections.is_empty() {
            return Ok(Vec::new());
        }

        let fetch_limit = (limit * 4).clamp(limit, 400);
        let mut verified: Vec<SearchHit> = Vec::with_capacity(limit);
        let mut seen_paths: HashSet<String> = HashSet::new();

        let passes: Vec<(&str, bool)> = match &plan.relaxed {
            Some(relaxed) => vec![(&plan.strict, true), (relaxed, false)],
            None => vec![(&plan.strict, true)],
        };

        for (fts_expr, is_strict) in passes {
            if verified.len() >= limit {
                break;
            }
            let candidates = self.run_fts_query_raw(fts_expr, &allowed_collections, fetch_limit)?;
            for mut hit in candidates {
                if !seen_paths.insert(hit.path.clone()) {
                    continue;
                }
                let Ok(rec) = self.get_by_path(&hit.path) else {
                    continue;
                };
                if rec.delete_time.is_some() {
                    continue;
                }
                let allowed = self
                    .evaluate_record_policy(
                        principal,
                        Some(actor),
                        &hit.collection,
                        &hit.collection,
                        &rec,
                        crate::access::RecordVerb::Read,
                        None,
                    )?
                    .is_allow();
                if !allowed {
                    continue;
                }
                let redacted = self.redact_resource_for_actor(
                    principal,
                    Some(actor),
                    &hit.collection,
                    &rec,
                )?;
                if let Some(ref expr) = parsed_filter {
                    let redacted_json = redacted.to_json();
                    if !filter::eval(expr, &redacted_json) {
                        continue;
                    }
                }
                if redacted.data.len() < rec.data.len() {
                    // Re-verify against redacted visible text so hidden fields cannot leak.
                    let visible_title = extract_title(&redacted.id, &redacted.data);
                    let visible_body = extract_body(&redacted.data);
                    let hay = format!("{visible_title} {visible_body}");
                    if !visible_text_matches_plan(&hay, &plan, is_strict) {
                        continue;
                    }
                    hit.title = visible_title;
                    hit.snippet = visible_body.chars().take(160).collect();
                }
                // Slightly discount relaxed OR hits relative to strict AND hits.
                let base_score = normalize_bm25(hit.rank);
                hit.score = if is_strict {
                    base_score
                } else {
                    base_score * 0.85
                };
                hit.match_source = "fts".into();
                verified.push(hit);
                if verified.len() >= limit {
                    break;
                }
            }
        }
        Ok(verified)
    }

    fn run_fts_query_raw(
        &self,
        fts_expr: &str,
        allowed_collections: &[String],
        fetch_limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let mut sql = String::from(
            "SELECT f.path, f.collection, r.id, f.owner, f.title,
                    snippet(records_fts, 4, '', '', '…', 18),
                    bm25(records_fts, 10.0, 1.0),
                    r.update_time
             FROM records_fts f
             JOIN records r
               ON r.collection = f.collection
              AND r.path = f.path
             WHERE records_fts MATCH ?
               AND r.delete_time IS NULL",
        );
        let mut values: Vec<SqlValue> = vec![SqlValue::Text(fts_expr.to_string())];
        let coll_marks = vec!["?"; allowed_collections.len()].join(", ");
        sql.push_str(&format!(" AND f.collection IN ({coll_marks})"));
        values.extend(allowed_collections.iter().cloned().map(SqlValue::Text));
        sql.push_str(" ORDER BY bm25(records_fts, 10.0, 1.0) ASC, r.update_time DESC LIMIT ?");
        values.push(SqlValue::Integer(fetch_limit as i64));

        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(values), |r| {
                let rank: f64 = r.get(6)?;
                Ok(SearchHit {
                    path: r.get(0)?,
                    collection: r.get(1)?,
                    id: r.get(2)?,
                    owner: r.get(3)?,
                    title: r.get(4)?,
                    snippet: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    rank,
                    score: normalize_bm25(rank),
                    match_source: "fts".into(),
                    update_time: r.get(7)?,
                    fields: None,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fts_tracks_create_update_delete_undelete_and_scopes() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["receipts", "tasks"]);

        let r1 = store
            .create(
                "receipts",
                Some("rc1"),
                json!({"merchant": "Costco Wholesale", "purchase_time": "2026-11-26T10:00:00Z", "total": {"amount": 142.50, "currency_code": "USD"}, "ext": {"demo": {"notes": "dental floss and vitamins"}}}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "tasks",
                Some("t1"),
                json!({"title": "Schedule dentist appointment", "done": false}),
                "people/alex",
            )
            .unwrap();

        let admin = Principal::Superuser {
            id: "alex".into(),
            email: "alex@example.com".into(),
        };
        let hits = store.search(&admin, "dent", None, 20).unwrap();
        assert_eq!(hits.len(), 2);

        // Punctuation and quotes never fail; queries with no matching terms return empty.
        let hits = store
            .search(&admin, "\"Nonexistent\": (xylophone) -foo!", None, 20)
            .unwrap();
        assert!(hits.is_empty());
        // Natural-language / relaxed multi-term query still finds Costco vitamins via OR fallback.
        let hits = store
            .search(&admin, "\"Costco\": (vitamins) -foo!", None, 20)
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, r1.path());
        let hits = store.search(&admin, "\"Costco\": vitamins!", None, 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path, r1.path());

        // Scoped app can only see permitted collections.
        let scoped_app = Principal::App {
            id: "helper".into(),
            scopes: vec!["tasks:read".into()],
            extensions: vec![],
            user: None,
            granted: vec![],
            cel_constraint: None,
        };
        let hits = store.search(&scoped_app, "dent", None, 20).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].collection, "tasks");

        // Update refreshes FTS content.
        store
            .update(
                "receipts",
                "rc1",
                json!({"ext": {"demo": {"notes": "olive oil and parmesan"}}}),
                None,
                "people/alex",
            )
            .unwrap();
        assert!(store
            .search(&admin, "vitamins", None, 20)
            .unwrap()
            .is_empty());
        assert_eq!(
            store.search(&admin, "parmesan", None, 20).unwrap().len(),
            1
        );

        // Soft-delete removes from FTS; undelete restores it.
        store.delete("receipts", "rc1", None, "people/alex").unwrap();
        assert!(store
            .search(&admin, "parmesan", None, 20)
            .unwrap()
            .is_empty());
        store
            .undelete("receipts", "rc1", None, "people/alex")
            .unwrap();
        assert_eq!(
            store.search(&admin, "parmesan", None, 20).unwrap().len(),
            1
        );
    }

    #[test]
    fn fts_query_plan_strips_stopwords_preserves_phrases_and_relaxes() {
        let plan = parse_fts_query("what did we decide about \"auth migration\" last week").unwrap();
        assert!(plan.strict.contains("\"auth migration\""));
        assert!(plan.strict.contains("\"decide\"*"));
        assert!(!plan.strict.contains("\"what\""));
        assert!(!plan.strict.contains("\"did\""));
        assert!(plan.relaxed.as_deref().unwrap().contains(" OR "));

        // Stopword-only query still works without returning None.
        let stop_only = parse_fts_query("to be or not").unwrap();
        assert!(stop_only.strict.contains("\"not\"*"));

        // Underscore identifiers stay intact.
        let ident = parse_fts_query("auth_v2 token_mode").unwrap();
        assert!(ident.strict.contains("\"auth_v2\"*"));
        assert!(ident.strict.contains("\"token_mode\"*"));
    }

    #[test]
    fn chunk_text_splits_with_overlap_and_caps_count() {
        let short = "hello world";
        assert_eq!(chunk_text(short, 100, 20, 4), vec!["hello world"]);

        let long = (0..60)
            .map(|i| format!("Sentence number {i} discussing distributed context storage."))
            .collect::<Vec<_>>()
            .join(" ");
        let chunks = chunk_text(&long, 400, 60, 16);
        assert!(chunks.len() >= 4);
        assert!(chunks.len() <= 16);
        // Each chunk stays within max_chars.
        for c in &chunks {
            assert!(c.chars().count() <= 400);
        }
    }
}

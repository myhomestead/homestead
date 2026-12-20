//! Global full-text search across dynamic household collections using SQLite FTS5.
//!
//! `records_fts` is kept synchronized transactionally whenever records are
//! created, updated, soft-deleted, undeleted, or purged. Queries always enforce
//! caller collection scopes and owner visibility rules so unauthorized records
//! never appear in search results.

use std::collections::HashSet;

use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::auth::Principal;
use crate::store::{Resource, Store};
use crate::Result;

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
const MAX_BODY_CHARS: usize = 16_000;

#[derive(Debug, Clone, Serialize)]
pub struct SearchHit {
    pub path: String,
    pub collection: String,
    pub id: String,
    pub owner: String,
    pub title: String,
    pub snippet: String,
    pub rank: f64,
    pub update_time: String,
}

/// Picks the best human-readable title from a record's fields.
pub fn extract_title(id: &str, data: &Map<String, Value>) -> String {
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
        if let Some(s) = data.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.chars().take(200).collect();
            }
        }
    }
    id.to_string()
}

/// Flattens a record's JSON object into searchable plain text.
pub fn extract_body(data: &Map<String, Value>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut len = 0usize;
    collect_value_text(&Value::Object(data.clone()), &mut parts, &mut len);
    parts.join(" ")
}

fn collect_value_text(value: &Value, out: &mut Vec<String>, len: &mut usize) {
    if *len >= MAX_BODY_CHARS {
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
            let remaining = MAX_BODY_CHARS.saturating_sub(*len);
            if remaining == 0 {
                return;
            }
            let piece: String = trimmed.chars().take(remaining).collect();
            *len += piece.len() + 1;
            out.push(piece);
        }
        Value::Array(items) => {
            for item in items {
                collect_value_text(item, out, len);
                if *len >= MAX_BODY_CHARS {
                    break;
                }
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "path" | "id" | "owner" | "create_time" | "update_time" | "delete_time" | "etag"
                ) {
                    continue;
                }
                collect_value_text(v, out, len);
                if *len >= MAX_BODY_CHARS {
                    break;
                }
            }
        }
    }
}

/// Updates or removes a single record in `records_fts`.
pub(crate) fn sync_record_conn(conn: &Connection, res: &Resource) -> Result<()> {
    let path = res.path();
    conn.execute("DELETE FROM records_fts WHERE path = ?1", params![path])?;
    if res.delete_time.is_some() {
        return Ok(());
    }
    let title = extract_title(&res.id, &res.data);
    let body = extract_body(&res.data);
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
    let mut stmt = conn.prepare(
        "SELECT collection, id, owner, data FROM records WHERE delete_time IS NULL",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(stmt);
    for (collection, id, owner, raw) in rows {
        let data: Map<String, Value> = serde_json::from_str(&raw).unwrap_or_default();
        let path = format!("{collection}/{id}");
        let title = extract_title(&id, &data);
        let body = extract_body(&data);
        conn.execute(
            "INSERT INTO records_fts (path, collection, owner, title, body)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![path, collection, owner, title, body],
        )?;
    }
    Ok(())
}

/// Converts arbitrary user input into a safe FTS5 MATCH expression.
/// Each alphanumeric token is quoted and suffix-matched with `*` so partial
/// words match cleanly and punctuation can never cause an FTS5 syntax error.
pub fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .take(16)
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

impl Store {
    /// Full-text search across all collections the caller can read.
    pub fn search(
        &self,
        principal: &Principal,
        query: &str,
        collections: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search_with_actor(principal, None, query, collections, limit)
    }

    /// Like [`search`], using a pre-built [`ActorContext`] (e.g., MCP `as_agent_channel()`).
    pub fn search_with_actor(
        &self,
        principal: &Principal,
        actor_override: Option<&crate::policy::ActorContext>,
        query: &str,
        collections: Option<&[String]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let Some(fts_query) = build_fts_query(query) else {
            return Ok(Vec::new());
        };
        let limit = limit.clamp(1, MAX_SEARCH_LIMIT);

        let all_collections: Vec<String> = self
            .collections()?
            .into_iter()
            .map(|c| c.name)
            .collect();
        let requested: Option<HashSet<&str>> =
            collections.map(|cs| cs.iter().map(String::as_str).collect());
        let allowed_collections: Vec<String> = all_collections
            .into_iter()
            .filter(|name| {
                requested
                    .as_ref()
                    .is_none_or(|set| set.contains(name.as_str()))
                    && !matches!(
                        self.list_visibility_filter_with_actor(
                            principal,
                            actor_override,
                            name,
                            name
                        ),
                        Ok(crate::access::VisibilityFilter::None)
                    )
            })
            .collect();
        if allowed_collections.is_empty() {
            return Ok(Vec::new());
        }

        // Fetch a slightly wider candidate pool so post-filtering (grants, collection policies,
        // field-level read redaction) still fills up to `limit` hits cleanly.
        let fetch_limit = (limit * 4).clamp(limit, 400);

        let mut sql = String::from(
            "SELECT f.path, f.collection, r.id, f.owner, f.title,
                    snippet(records_fts, 4, '', '', '…', 18),
                    bm25(records_fts, 10.0, 1.0),
                    r.update_time
             FROM records_fts f
             JOIN records r
               ON r.collection = f.collection
              AND (r.collection || '/' || r.id) = f.path
             WHERE records_fts MATCH ?
               AND r.delete_time IS NULL",
        );
        let mut values: Vec<SqlValue> = vec![SqlValue::Text(fts_query)];

        let coll_marks = vec!["?"; allowed_collections.len()].join(", ");
        sql.push_str(&format!(" AND f.collection IN ({coll_marks})"));
        values.extend(allowed_collections.into_iter().map(SqlValue::Text));

        sql.push_str(" ORDER BY bm25(records_fts, 10.0, 1.0) ASC, r.update_time DESC LIMIT ?");
        values.push(SqlValue::Integer(fetch_limit as i64));

        let candidates: Vec<SearchHit> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map(params_from_iter(values), |r| {
                    Ok(SearchHit {
                        path: r.get(0)?,
                        collection: r.get(1)?,
                        id: r.get(2)?,
                        owner: r.get(3)?,
                        title: r.get(4)?,
                        snippet: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        rank: r.get(6)?,
                        update_time: r.get(7)?,
                    })
                })?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            rows
        };

        let owned_actor;
        let actor = match actor_override {
            Some(a) => a,
            None => {
                owned_actor = self.actor_context(principal)?;
                &owned_actor
            }
        };
        let query_tokens: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|t| !t.is_empty())
            .map(str::to_ascii_lowercase)
            .collect();

        let mut verified = Vec::with_capacity(limit);
        for mut hit in candidates {
            let Ok(rec) = self.get(&hit.collection, &hit.id) else {
                continue;
            };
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
            let redacted =
                self.redact_resource_for_actor(principal, Some(actor), &hit.collection, &rec)?;
            if redacted.data.len() < rec.data.len() {
                // Re-verify that the query matches the redacted visible text, preventing
                // FTS side-channel leaks through hidden fields!
                let visible_title = extract_title(&redacted.id, &redacted.data);
                let visible_body = extract_body(&redacted.data);
                let hay = format!("{visible_title} {visible_body}").to_ascii_lowercase();
                if !query_tokens.iter().all(|t| hay.contains(t.as_str())) {
                    continue;
                }
                hit.title = visible_title;
                hit.snippet = visible_body.chars().take(160).collect();
            }
            verified.push(hit);
            if verified.len() >= limit {
                break;
            }
        }
        Ok(verified)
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

        // Punctuation and quotes never fail.
        let hits = store
            .search(&admin, "\"Costco\": (vitamins) -foo!", None, 20)
            .unwrap();
        assert!(hits.is_empty()); // "foo" doesn't match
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
}

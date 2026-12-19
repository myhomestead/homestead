//! AEP-friendly `expand` resolver for collection list (`GET /v1/{collection}`)
//! and batch get (`POST /v1/{collection}:batchGet`).
//!
//! Keeps records in `results` 100% normalized (canonical AEP-122 path strings,
//! preserving ETag and JSON Merge Patch semantics) while returning a side-loaded,
//! deduplicated `included` map keyed by canonical AEP-122 path (and an optional
//! `links` map when `links:<relation>` or `links:*` is requested).
//!
//! Security & bounds:
//! - Every included record is checked through [`crate::ops::visible_with_version`].
//! - Every included blob (`blobs/<id>`) is checked through [`crate::blobs::visible_blob`].
//! - Missing, soft-deleted, or unauthorized targets are silently omitted (never leaking existence).
//! - Hard limits: at most [`MAX_EXPAND_CLAUSES`] clauses, depth ≤ [`MAX_EXPAND_DEPTH`],
//!   and at most [`MAX_EXPAND_ITEMS`] total included resources per response.

use std::collections::{BTreeMap, HashSet};

use homestead_core::{Access, Error, Principal, Result};
use serde_json::{json, Value};

use crate::{blobs, ops, Hub};

pub const MAX_EXPAND_CLAUSES: usize = 16;
pub const MAX_EXPAND_DEPTH: usize = 2;
pub const MAX_EXPAND_ITEMS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandSpec {
    /// Follow a field reference path (depth 1 or 2), optionally inside `ext.<app>.*`.
    Field(Vec<String>),
    /// Include visible links touching each root record (`links:*` or `links:<relation>`)
    /// and side-load their target resources into `included`.
    Links { relation: Option<String> },
}

#[derive(Debug, Default)]
pub struct Expanded {
    pub included: BTreeMap<String, Value>,
    pub links: Option<BTreeMap<String, Vec<Value>>>,
}

fn is_valid_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 64
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parses a comma-separated `expand` query string (or list of clauses) into validated specs.
pub fn parse_expand_str(raw: &str) -> Result<Vec<ExpandSpec>> {
    let items: Vec<&str> = raw
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    parse_expand_clauses(&items)
}

/// Parses an `expand` field from a JSON body (either a comma-separated string or an array of strings).
pub fn parse_expand_value(val: &Value) -> Result<Vec<ExpandSpec>> {
    match val {
        Value::Null => Ok(Vec::new()),
        Value::String(s) => parse_expand_str(s),
        Value::Array(arr) => {
            let mut clauses = Vec::with_capacity(arr.len());
            for item in arr {
                let Some(s) = item.as_str() else {
                    return Err(Error::invalid("expand entries must be strings"));
                };
                for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                    clauses.push(part);
                }
            }
            parse_expand_clauses(&clauses)
        }
        _ => Err(Error::invalid(
            "expand must be a comma-separated string or an array of strings",
        )),
    }
}

fn parse_expand_clauses(clauses: &[&str]) -> Result<Vec<ExpandSpec>> {
    if clauses.len() > MAX_EXPAND_CLAUSES {
        return Err(Error::invalid(format!(
            "expand supports at most {MAX_EXPAND_CLAUSES} paths"
        )));
    }
    let mut specs = Vec::with_capacity(clauses.len());
    for &clause in clauses {
        if let Some(rel) = clause.strip_prefix("links:") {
            let rel = rel.trim();
            if rel.is_empty() {
                return Err(Error::invalid(
                    "links expand must specify a relation name or `*` (e.g. `links:from_document` or `links:*`)",
                ));
            }
            if rel == "*" {
                specs.push(ExpandSpec::Links { relation: None });
            } else {
                if !is_valid_segment(rel) {
                    return Err(Error::invalid(format!(
                        "invalid link relation in expand: \"{rel}\""
                    )));
                }
                specs.push(ExpandSpec::Links {
                    relation: Some(rel.to_string()),
                });
            }
            continue;
        }
        let segments: Vec<String> = clause.split('.').map(str::to_string).collect();
        if segments.is_empty() || segments.iter().any(|s| !is_valid_segment(s)) {
            return Err(Error::invalid(format!("invalid expand path \"{clause}\"")));
        }
        // `ext.<app>.<field>[.<nested>]` has a 2-segment namespace prefix before field hops.
        let effective_depth = if segments.first().map(String::as_str) == Some("ext") {
            if segments.len() < 3 {
                return Err(Error::invalid(format!(
                    "ext expand path must be `ext.<app>.<field>` (got \"{clause}\")"
                )));
            }
            segments.len() - 2
        } else {
            segments.len()
        };
        if effective_depth > MAX_EXPAND_DEPTH {
            return Err(Error::invalid(format!(
                "expand depth cannot exceed {MAX_EXPAND_DEPTH} (got \"{clause}\")"
            )));
        }
        specs.push(ExpandSpec::Field(segments));
    }
    Ok(specs)
}

fn split_candidate_path(raw: &str) -> Option<(&str, &str)> {
    let (coll, id) = raw.split_once('/')?;
    if coll.is_empty() || id.is_empty() || id.contains('/') {
        return None;
    }
    Some((coll, id))
}

struct Resolver<'a> {
    hub: &'a Hub,
    who: &'a Principal,
    schema_ver: Option<u32>,
    included: BTreeMap<String, Value>,
    attempted: HashSet<String>,
}

impl<'a> Resolver<'a> {
    fn new(hub: &'a Hub, who: &'a Principal, schema_ver: Option<u32>) -> Self {
        Self {
            hub,
            who,
            schema_ver,
            included: BTreeMap::new(),
            attempted: HashSet::new(),
        }
    }

    fn resolve_path(&mut self, raw_path: &str) -> Option<Value> {
        let (coll, id) = split_candidate_path(raw_path)?;
        let canonical = format!("{coll}/{id}");
        if let Some(existing) = self.included.get(&canonical) {
            return Some(existing.clone());
        }
        if self.included.len() >= MAX_EXPAND_ITEMS || !self.attempted.insert(canonical.clone()) {
            return None;
        }
        let resolved = if coll == "blobs" {
            blobs::visible_blob(self.hub, self.who, id).and_then(|b| serde_json::to_value(b).ok())
        } else {
            ops::visible_with_version(
                self.hub,
                self.who,
                coll,
                id,
                Access::Read,
                self.schema_ver,
            )
            .ok()
            .map(|r| r.to_json())
        };
        if let Some(val) = resolved {
            self.included.insert(canonical, val.clone());
            Some(val)
        } else {
            None
        }
    }

    fn walk(&mut self, current: &Value, segments: &[String], seg_idx: usize, hops: usize) {
        if self.included.len() >= MAX_EXPAND_ITEMS || seg_idx >= segments.len() {
            return;
        }
        let seg = &segments[seg_idx];
        let Some(field_val) = current.get(seg.as_str()) else {
            return;
        };
        self.walk_value(field_val, segments, seg_idx + 1, hops);
    }

    fn walk_value(&mut self, val: &Value, segments: &[String], next_idx: usize, hops: usize) {
        if self.included.len() >= MAX_EXPAND_ITEMS {
            return;
        }
        match val {
            Value::String(s) => {
                if hops >= MAX_EXPAND_DEPTH {
                    return;
                }
                if let Some(target) = self.resolve_path(s) {
                    if next_idx < segments.len() {
                        self.walk(&target, segments, next_idx, hops + 1);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    if self.included.len() >= MAX_EXPAND_ITEMS {
                        break;
                    }
                    self.walk_value(item, segments, next_idx, hops);
                }
            }
            Value::Object(_) if next_idx < segments.len() => {
                self.walk(val, segments, next_idx, hops);
            }
            _ => {}
        }
    }
}

/// Resolves all requested `specs` for a slice of already-authorized root record JSON objects.
pub fn resolve(
    hub: &Hub,
    who: &Principal,
    roots: &[Value],
    specs: &[ExpandSpec],
    schema_ver: Option<u32>,
) -> Expanded {
    let mut resolver = Resolver::new(hub, who, schema_ver);
    let mut links_map: Option<BTreeMap<String, Vec<Value>>> = None;

    for spec in specs {
        match spec {
            ExpandSpec::Field(segments) => {
                for rec in roots {
                    if resolver.included.len() >= MAX_EXPAND_ITEMS {
                        break;
                    }
                    resolver.walk(rec, segments, 0, 0);
                }
            }
            ExpandSpec::Links { relation } => {
                let map = links_map.get_or_insert_with(BTreeMap::new);
                for rec in roots {
                    let Some(rec_path) = rec.get("path").and_then(Value::as_str) else {
                        continue;
                    };
                    let Ok(Value::Array(link_rows)) = ops::link_list_with_version(
                        hub,
                        who,
                        rec_path,
                        relation.as_deref(),
                        Some("both"),
                        schema_ver,
                    ) else {
                        continue;
                    };
                    let entry = map.entry(rec_path.to_string()).or_default();
                    for row in link_rows {
                        if !entry.contains(&row) {
                            entry.push(row.clone());
                        }
                        if let Some(fp) = row.get("from_path").and_then(Value::as_str) {
                            if fp != rec_path {
                                resolver.resolve_path(fp);
                            }
                        }
                        if let Some(tp) = row.get("to_path").and_then(Value::as_str) {
                            if tp != rec_path {
                                resolver.resolve_path(tp);
                            }
                        }
                    }
                }
            }
        }
    }

    Expanded {
        included: resolver.included,
        links: links_map,
    }
}

/// Attaches `included` (and optional `links`) onto a list or batchGet JSON envelope.
pub fn attach_to_envelope(envelope: &mut Value, expanded: Expanded) {
    envelope["included"] = json!(expanded.included);
    if let Some(links) = expanded.links {
        envelope["links"] = json!(links);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fields_ext_and_links_and_enforces_limits() {
        let specs = parse_expand_str("author, receipt.document, ext.recipes.cover, links:from_document, links:*").unwrap();
        assert_eq!(
            specs,
            vec![
                ExpandSpec::Field(vec!["author".into()]),
                ExpandSpec::Field(vec!["receipt".into(), "document".into()]),
                ExpandSpec::Field(vec!["ext".into(), "recipes".into(), "cover".into()]),
                ExpandSpec::Links {
                    relation: Some("from_document".into())
                },
                ExpandSpec::Links { relation: None },
            ]
        );
        // Depth > 2 rejected
        assert!(parse_expand_str("a.b.c").is_err());
        assert!(parse_expand_str("ext.app.a.b.c").is_err());
        // Empty links relation rejected
        assert!(parse_expand_str("links:").is_err());
        // Too many clauses rejected
        let many = (0..17).map(|i| format!("f{i}")).collect::<Vec<_>>().join(",");
        assert!(parse_expand_str(&many).is_err());
    }
}

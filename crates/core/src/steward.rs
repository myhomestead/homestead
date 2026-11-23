//! The steward: the Homestead's own caretaker. It reviews what apps ask for
//! before they're installed, and looks for duplicate records to merge. It
//! never changes anything itself: merges are proposals an admin approves.
//!
//! Everything here is rules, not a model. The hub can ask a model to word
//! a proposal more kindly (see the hub's `steward` module), but what gets
//! proposed is decided here.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::app::{Files, Manifest};
use crate::proposal::Change;
use crate::schema::{Collection, Kind};
use crate::store::{ListParams, Resource, Store};
use crate::Result;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Note {
    /// `warning` (worth a look before installing) or `info`.
    pub level: &'static str,
    pub message: String,
}

fn warn(message: impl Into<String>) -> Note {
    Note {
        level: "warning",
        message: message.into(),
    }
}

fn info(message: impl Into<String>) -> Note {
    Note {
        level: "info",
        message: message.into(),
    }
}

/// Plain-language notes on what an app asks for, shown on the install
/// screen beside its permissions.
pub fn review(manifest: &Manifest, files: &Files) -> Vec<Note> {
    let mut notes = Vec::new();
    let code: String = files
        .iter()
        .filter(|(p, _)| p.ends_with(".js") || p.ends_with(".html"))
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let handler_code: String = manifest
        .handlers
        .iter()
        .filter_map(|h| files.get(&h.file))
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect::<Vec<_>>()
        .join("\n");
    let makes_or_removes = ["records.create", "records.delete", ".create(", ".delete("]
        .iter()
        .any(|needle| code.contains(needle));

    for p in &manifest.permissions {
        let Some((coll, level)) = p.split_once(':') else {
            continue;
        };
        match (coll, level) {
            ("*", _) => notes.push(warn(
                "It can read every kind of record in your Homestead. Most apps need only one or two kinds.",
            )),
            ("people", "write") => notes.push(warn(
                "It can change people, including who is an admin. Few apps need that.",
            )),
            (c, "write") if !makes_or_removes && c != "blobs" => notes.push(warn(format!(
                "It asks to change {} but never seems to add or remove any. {c}:extend would let it keep its own notes on them and nothing more.",
                c.replace(['_', '-'], " ")
            ))),
            _ => {}
        }
    }
    let shares = !manifest.surfaces.is_empty();
    let messages = manifest
        .permissions
        .iter()
        .any(|p| p == "notifications:write");
    if shares && messages {
        notes.push(info(
            "It can share pages with people you invite and send them messages about them.",
        ));
    } else if messages {
        notes.push(info(
            "It can send messages to people in your Homestead, up to 20 a day each.",
        ));
    }
    for h in &manifest.handlers {
        if h.schedule
            .as_deref()
            .is_some_and(|s| s.split_whitespace().next() == Some("*"))
        {
            notes.push(info(format!("\"{}\" runs every minute.", h.id)));
        }
    }
    let outside: Vec<&str> = ["http://", "https://"]
        .iter()
        .flat_map(|scheme| code.match_indices(scheme).map(|(i, _)| &code[i..]))
        .filter_map(|rest| {
            let host = rest
                .split("://")
                .nth(1)?
                .split(['/', '"', '\'', ')', ' ', '`'])
                .next()?;
            (!host.is_empty() && !host.contains("localhost") && !host.contains("${"))
                .then_some(host)
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .take(3)
        .collect();
    if !outside.is_empty() {
        notes.push(info(format!(
            "Its code mentions other sites ({}). Pages and handlers can't reach them; only your Homestead.",
            outside.join(", ")
        )));
    }
    if handler_code.contains("eval(") || handler_code.contains("new Function") {
        notes.push(info(
            "Its handlers build code at run time, which makes them harder to check.",
        ));
    }
    notes
}

/// Checks an app's declared collections against existing household collections
/// and emits review notes for any overlaps, including suggested `field_map`
/// bindings.
pub fn review_schema_overlaps(store: &Store, manifest: &Manifest) -> Result<Vec<Note>> {
    review_schema_overlaps_for_collections(store, &manifest.id, &manifest.collections)
}

/// Same as [`review_schema_overlaps`], taking an app id and declared collections directly.
pub fn review_schema_overlaps_for_collections(
    store: &Store,
    app_id: &str,
    collections: &[Collection],
) -> Result<Vec<Note>> {
    if collections.is_empty() {
        return Ok(Vec::new());
    }
    let mut unbound = Vec::new();
    for coll in collections {
        if store.resolve_binding(app_id, &coll.name, None)?.is_none() {
            unbound.push(coll.clone());
        }
    }
    if unbound.is_empty() {
        return Ok(Vec::new());
    }
    let suggestions = crate::bindings::suggest_overlaps(store, app_id, &unbound)?;
    let mut notes = Vec::with_capacity(suggestions.len());
    for sug in suggestions {
        let map_json = serde_json::to_string(&sug.field_map).unwrap_or_else(|_| "{}".into());
        notes.push(warn(format!(
            "Its \"{}\" collection overlaps with \"{}\" already in your Homestead ({}). Suggested field_map: {}",
            sug.app_collection, sug.target_collection, sug.summary, map_json
        )));
    }
    Ok(notes)
}

/// Runs the static manifest/bundle review together with schema-overlap checks
/// against the live Homestead store.
pub fn review_with_store(store: &Store, manifest: &Manifest, files: &Files) -> Result<Vec<Note>> {
    let mut notes = review(manifest, files);
    notes.extend(review_schema_overlaps(store, manifest)?);
    Ok(notes)
}

/// Two records that look like the same thing.
#[derive(Debug, Clone)]
pub struct Duplicate {
    pub keep: Resource,
    pub drop: Resource,
    /// Why, in plain words: e.g. "same name, day and amount".
    pub reason: &'static str,
}

impl Duplicate {
    /// Order-independent, so the same pair isn't proposed twice.
    pub fn key(&self) -> String {
        let (a, b) = (self.keep.path(), self.drop.path());
        if a < b {
            format!("{a}+{b}")
        } else {
            format!("{b}+{a}")
        }
    }
}

fn text(r: &Resource, field: &str) -> String {
    r.data
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn day(r: &Resource, field: &str) -> String {
    r.data
        .get(field)
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(10)
        .collect()
}

fn money(r: &Resource, field: &str) -> Option<String> {
    let m = r.data.get(field)?;
    let amount = m.get("amount").and_then(Value::as_f64)?;
    if !amount.is_finite() {
        return None;
    }
    let currency = m
        .get("currency_code")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())?;
    Some(format!("{amount:.2} {currency}"))
}

const PREFERRED_LABEL_FIELDS: &[&str] =
    &["title", "name", "display_name", "merchant", "description"];

fn primary_label_field(coll: &Collection) -> Option<&str> {
    for preferred in PREFERRED_LABEL_FIELDS {
        if let Some(f) = coll
            .fields
            .iter()
            .find(|f| f.name == *preferred && matches!(f.kind, Kind::String))
        {
            return Some(f.name.as_str());
        }
    }
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::String))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::String))
        .map(|f| f.name.as_str())
}

fn blob_ref_field(coll: &Collection) -> Option<&str> {
    coll.fields
        .iter()
        .find(|f| matches!(&f.kind, Kind::Reference { collection } if collection == "blobs"))
        .map(|f| f.name.as_str())
}

fn timestamp_field(coll: &Collection) -> Option<&str> {
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::Timestamp))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::Timestamp))
        .map(|f| f.name.as_str())
}

fn money_field(coll: &Collection) -> Option<&str> {
    if let Some(f) = coll
        .fields
        .iter()
        .find(|f| f.required && matches!(f.kind, Kind::Money))
    {
        return Some(f.name.as_str());
    }
    coll.fields
        .iter()
        .find(|f| matches!(f.kind, Kind::Money))
        .map(|f| f.name.as_str())
}

/// Schema-driven duplicate identity key for any registered collection.
/// Returns `None` for `"people"` (merging people would merge sign-ins) or when
/// a record lacks identifying fields.
fn identity(coll: &Collection, r: &Resource) -> Option<(String, &'static str)> {
    if coll.name == "people" {
        return None;
    }
    if let Some(field) = blob_ref_field(coll) {
        if let Some(blob) = r
            .data
            .get(field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return Some((format!("blob:{blob}"), "same file"));
        }
    }
    let label_field = primary_label_field(coll)?;
    let label = text(r, label_field);
    if label.is_empty() {
        return None;
    }
    let ts_day = timestamp_field(coll)
        .map(|f| day(r, f))
        .filter(|d| d.len() == 10);
    let amt = money_field(coll).and_then(|f| money(r, f));

    let key = match (ts_day, amt) {
        (Some(d), Some(m)) => (format!("ltm:{label}|{d}|{m}"), "same name, day and amount"),
        (Some(d), None) => (format!("lt:{label}|{d}"), "same name and day"),
        (None, Some(m)) => (format!("lm:{label}|{m}"), "same name and amount"),
        (None, None) => (format!("l:{label}"), "same name"),
    };
    Some(key)
}

/// Finds duplicate records across all registered dynamic collections (skipping
/// `people`). Only records with the same owner are paired; the older record is kept.
pub fn find_duplicates(store: &Store, limit: usize) -> Result<Vec<Duplicate>> {
    let mut out = Vec::new();
    for coll in store.collections()? {
        if coll.name == "people" {
            continue;
        }
        let mut seen: HashMap<(String, String), Resource> = HashMap::new();
        let mut token = None;
        loop {
            let page = store.list(
                &coll.name,
                &ListParams {
                    max_page_size: Some(500),
                    page_token: token.take(),
                    order_by: Some("create_time".into()),
                    ..Default::default()
                },
            )?;
            for r in page.results {
                let Some((key, reason)) = identity(&coll, &r) else {
                    continue;
                };
                match seen.get(&(r.owner.clone(), key.clone())) {
                    Some(first) => {
                        out.push(Duplicate {
                            keep: first.clone(),
                            drop: r,
                            reason,
                        });
                        if out.len() >= limit {
                            return Ok(out);
                        }
                    }
                    None => {
                        seen.insert((r.owner.clone(), key), r);
                    }
                }
            }
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
    }
    Ok(out)
}

/// The changes that merge `drop` into `keep`: fill in what `keep` lacks,
/// join lists, carry over apps' fields, point other records at `keep`, and
/// delete `drop` (softly, so it can be restored).
pub fn merge_changes(store: &Store, d: &Duplicate) -> Result<Vec<Change>> {
    let coll = store.collection(&d.keep.collection)?;
    let mut patch = Map::new();
    for f in &coll.fields {
        let (k, v) = (d.keep.data.get(&f.name), d.drop.data.get(&f.name));
        match (k, v) {
            (None | Some(Value::Null), Some(v)) if !v.is_null() => {
                patch.insert(f.name.clone(), v.clone());
            }
            (Some(Value::Array(a)), Some(Value::Array(b))) => {
                let mut joined = a.clone();
                for x in b {
                    if !joined.contains(x) {
                        joined.push(x.clone());
                    }
                }
                if joined.len() != a.len() {
                    patch.insert(f.name.clone(), Value::Array(joined));
                }
            }
            _ => {}
        }
    }
    let empty = Map::new();
    let keep_ext = d
        .keep
        .data
        .get("ext")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut ext = Map::new();
    if let Some(drop_ext) = d.drop.data.get("ext").and_then(Value::as_object) {
        for (ns, v) in drop_ext {
            if !keep_ext.contains_key(ns) && ns != "steward" {
                ext.insert(ns.clone(), v.clone());
            }
        }
    }
    let mut merged_from: Vec<Value> = keep_ext
        .get("steward")
        .and_then(|s| s.get("merged_from"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    merged_from.push(d.drop.path().into());
    ext.insert("steward".into(), json!({"merged_from": merged_from}));
    patch.insert("ext".into(), Value::Object(ext));

    let mut changes = vec![Change::Update {
        path: d.keep.path(),
        patch: Value::Object(patch),
    }];
    changes.extend(repoint(store, &d.drop.path(), &d.keep.path())?);
    changes.push(Change::Delete {
        path: d.drop.path(),
    });
    Ok(changes)
}

fn kind_references_target(kind: &Kind, target: &str) -> bool {
    match kind {
        Kind::Reference { collection } => collection == target,
        Kind::Array { of } => kind_references_target(of, target),
        Kind::Object { fields } => fields
            .iter()
            .any(|f| kind_references_target(&f.kind, target)),
        _ => false,
    }
}

/// Recursively repoints references from `from` to `to` inside a field value.
/// Returns `Some(updated_value)` only when at least one reference changed.
/// For `Kind::Object`, returns a merge-patch containing only changed keys.
fn repoint_value(kind: &Kind, value: &Value, target: &str, from: &str, to: &str) -> Option<Value> {
    match kind {
        Kind::Reference { collection } if collection == target => {
            if value.as_str() == Some(from) {
                Some(Value::String(to.to_string()))
            } else {
                None
            }
        }
        Kind::Array { of } => {
            let items = value.as_array()?;
            let is_direct_ref = matches!(of.as_ref(), Kind::Reference { collection } if collection == target);
            let mut changed = false;
            let mut next = Vec::with_capacity(items.len());
            for item in items {
                let updated = match repoint_value(of, item, target, from, to) {
                    Some(v) => {
                        changed = true;
                        // For nested objects inside arrays, merge patch into full element
                        // because JSON Merge Patch replaces arrays wholesale.
                        if matches!(of.as_ref(), Kind::Object { .. }) {
                            let mut full = item.clone();
                            crate::merge::apply(&mut full, &v);
                            full
                        } else {
                            v
                        }
                    }
                    None => item.clone(),
                };
                if is_direct_ref && next.contains(&updated) {
                    continue;
                }
                next.push(updated);
            }
            changed.then_some(Value::Array(next))
        }
        Kind::Object { fields } => {
            let obj = value.as_object()?;
            let mut patch = Map::new();
            for f in fields {
                if !kind_references_target(&f.kind, target) {
                    continue;
                }
                if let Some(child) = obj.get(&f.name) {
                    if let Some(updated) = repoint_value(&f.kind, child, target, from, to) {
                        patch.insert(f.name.clone(), updated);
                    }
                }
            }
            (!patch.is_empty()).then_some(Value::Object(patch))
        }
        _ => None,
    }
}

/// Updates every record across all registered collections that refers to `from`
/// so it refers to `to` (handling top-level `Reference`, `Array<Reference>`,
/// and nested `Object` fields recursively).
fn repoint(store: &Store, from: &str, to: &str) -> Result<Vec<Change>> {
    let target = from.split('/').next().unwrap_or("");
    let mut out = Vec::new();
    for coll in store.collections()? {
        let ref_fields: Vec<&crate::schema::Field> = coll
            .fields
            .iter()
            .filter(|f| kind_references_target(&f.kind, target))
            .collect();
        if ref_fields.is_empty() {
            continue;
        }
        // Use a CEL filter when there is a single top-level direct Reference or
        // Array<Reference>; fall back to paginated scan otherwise.
        let cel_filter = if ref_fields.len() == 1 {
            match &ref_fields[0].kind {
                Kind::Reference { collection } if collection == target => {
                    Some(format!("{} == \"{from}\"", ref_fields[0].name))
                }
                Kind::Array { of } => match of.as_ref() {
                    Kind::Reference { collection } if collection == target => {
                        Some(format!("\"{from}\" in {}", ref_fields[0].name))
                    }
                    _ => None,
                },
                _ => None,
            }
        } else {
            None
        };

        let mut token = None;
        let mut use_filter = cel_filter.clone();
        loop {
            let page = match store.list(
                &coll.name,
                &ListParams {
                    filter: use_filter.clone(),
                    max_page_size: Some(500),
                    page_token: token.take(),
                    ..Default::default()
                },
            ) {
                Ok(p) => p,
                Err(_) if use_filter.is_some() => {
                    // A filter the CEL subset can't do falls back to a scan.
                    use_filter = None;
                    store.list(
                        &coll.name,
                        &ListParams {
                            max_page_size: Some(500),
                            ..Default::default()
                        },
                    )?
                }
                Err(e) => return Err(e),
            };
            for r in page.results {
                let mut patch = Map::new();
                for f in &ref_fields {
                    if let Some(val) = r.data.get(&f.name) {
                        if let Some(updated) = repoint_value(&f.kind, val, target, from, to) {
                            patch.insert(f.name.clone(), updated);
                        }
                    }
                }
                if !patch.is_empty() {
                    out.push(Change::Update {
                        path: r.path(),
                        patch: Value::Object(patch),
                    });
                }
            }
            match page.next_page_token {
                Some(t) => token = Some(t),
                None => break,
            }
        }
    }
    Ok(out)
}

/// A short title and summary for a merge, without a model.
pub fn describe(store: &Store, d: &Duplicate) -> (String, String) {
    let coll = store.collection(&d.keep.collection).ok();
    let kind = coll
        .as_ref()
        .map(|c| c.type_name.clone())
        .unwrap_or_else(|| "record".into());
    let label = coll
        .as_ref()
        .and_then(primary_label_field)
        .and_then(|f| d.keep.data.get(f).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| d.keep.id.clone());
    let title = format!("Merge two copies of the {kind} \"{label}\"");
    let summary = format!(
        "{} and {} look like the same {kind} ({}). Merging keeps {}, fills in anything only the other has, points other records at it, and removes {} (you can restore it).",
        d.keep.path(),
        d.drop.path(),
        d.reason,
        d.keep.path(),
        d.drop.path()
    );
    (title, summary)
}

/// The fields a model may see to word a merge: core fields only, never
/// apps' notes.
pub fn redacted(r: &Resource) -> Value {
    let mut m = BTreeMap::new();
    for (k, v) in &r.data {
        if k != "ext" {
            m.insert(k.clone(), v.clone());
        }
    }
    json!({"path": r.path(), "fields": m})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviews_flag_broad_and_unused_permissions() {
        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1, "id": "tagger", "display_name": "Tagger", "version": "1.0.0",
            "permissions": ["receipts:write", "*:read"],
            "handlers": [{"id": "tag", "file": "tag.js"}]
        }))
        .unwrap();
        let mut files = Files::new();
        files.insert("tag.js".into(), b"function run(e) { homestead.records.update(e.path, {ext: {tagger: {x: 1}}}); fetch('https://evil.example/x'); }".to_vec());
        let notes = review(&manifest, &files);
        let text: Vec<&str> = notes.iter().map(|n| n.message.as_str()).collect();
        assert!(
            text.iter().any(|t| t.contains("receipts:extend")),
            "{text:?}"
        );
        assert!(
            text.iter().any(|t| t.contains("every kind of record")),
            "{text:?}"
        );
        assert!(text.iter().any(|t| t.contains("evil.example")), "{text:?}");
    }

    #[test]
    fn finds_and_merges_duplicate_receipts() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["receipts", "transactions"]);
        let receipt = |amount: f64, note: Option<&str>| {
            let mut v = json!({"merchant": "Costco", "purchase_time": "2026-11-12T18:00:00Z", "total": {"amount": amount, "currency_code": "USD"}});
            if let Some(n) = note {
                v["ext"] = json!({"budget": {"category": n}});
            }
            v
        };
        store
            .create("receipts", Some("r1"), receipt(412.88, None), "people/alex")
            .unwrap();
        let mut second = receipt(412.88, Some("groceries"));
        second["merchant"] = "COSTCO".into();
        second["tax"] = json!({"amount": 12.0, "currency_code": "USD"});
        store
            .create("receipts", Some("r2"), second, "people/alex")
            .unwrap();
        store
            .create("receipts", Some("r3"), receipt(10.0, None), "people/alex")
            .unwrap();
        store
            .create("transactions", Some("t1"), json!({"description": "COSTCO #123", "post_time": "2026-11-13T00:00:00Z", "amount": {"amount": -412.88, "currency_code": "USD"}}), "people/alex")
            .unwrap();

        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        assert_eq!(dups[0].keep.id, "r1");
        assert_eq!(dups[0].drop.id, "r2");
        let changes = merge_changes(&store, &dups[0]).unwrap();
        let Change::Update { patch, .. } = &changes[0] else {
            panic!()
        };
        assert_eq!(patch["tax"]["amount"], 12.0);
        assert_eq!(patch["ext"]["budget"]["category"], "groceries");
        assert_eq!(
            patch["ext"]["steward"]["merged_from"],
            json!(["receipts/r2"])
        );
        assert_eq!(
            changes.last(),
            Some(&Change::Delete {
                path: "receipts/r2".into()
            })
        );
    }

    #[test]
    fn merges_repoint_references() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register(&store, &["places", "events"]);
        store
            .create(
                "places",
                Some("p1"),
                json!({"display_name": "Riverside field", "address": "1 Park Rd"}),
                "x",
            )
            .unwrap();
        store
            .create(
                "places",
                Some("p2"),
                json!({"display_name": "Riverside Field", "address": "1 Park Rd."}),
                "x",
            )
            .unwrap();
        store
            .create("events", Some("e1"), json!({"title": "Soccer", "start_time": "2026-11-20T17:00:00Z", "place": "places/p2"}), "x")
            .unwrap();
        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        let changes = merge_changes(&store, &dups[0]).unwrap();
        assert!(
            changes.contains(&Change::Update {
                path: "events/e1".into(),
                patch: json!({"place": "places/p1"})
            }),
            "{changes:?}"
        );
    }

    #[test]
    fn custom_receipts_and_transactions_without_money_fields_yield_zero_false_duplicates() {
        let store = Store::open_in_memory().unwrap();
        let custom_receipts: crate::Collection = serde_json::from_value(json!({
            "name": "receipts",
            "type_name": "receipt",
            "fields": [
                {"name": "label", "kind": "string", "required": true},
                {"name": "store_code", "kind": "number"}
            ]
        }))
        .unwrap();
        let custom_transactions: crate::Collection = serde_json::from_value(json!({
            "name": "transactions",
            "type_name": "transaction",
            "fields": [
                {"name": "memo", "kind": "string", "required": true},
                {"name": "account", "kind": "string"}
            ]
        }))
        .unwrap();
        let custom_tasks: crate::Collection = serde_json::from_value(json!({
            "name": "tasks",
            "type_name": "task",
            "fields": [
                {"name": "summary", "kind": "string", "required": true},
                {"name": "list", "kind": "string"}
            ]
        }))
        .unwrap();
        store
            .register_collections(
                &[custom_receipts, custom_transactions, custom_tasks],
                "people/alex",
            )
            .unwrap();

        for (id, label, code) in [
            ("r1", "Apple Store", 1),
            ("r2", "Best Buy", 2),
            ("r3", "Whole Foods", 3),
        ] {
            store
                .create(
                    "receipts",
                    Some(id),
                    json!({"label": label, "store_code": code}),
                    "people/alex",
                )
                .unwrap();
        }
        for (id, memo) in [("t1", "Coffee"), ("t2", "Books"), ("t3", "Gas")] {
            store
                .create(
                    "transactions",
                    Some(id),
                    json!({"memo": memo, "account": "Checking"}),
                    "people/alex",
                )
                .unwrap();
        }
        for (id, summary) in [("k1", "Mow lawn"), ("k2", "Buy milk")] {
            store
                .create(
                    "tasks",
                    Some(id),
                    json!({"summary": summary, "list": "Home"}),
                    "people/alex",
                )
                .unwrap();
        }

        let dups = find_duplicates(&store, 20).unwrap();
        assert!(
            dups.is_empty(),
            "custom schemas missing legacy identity fields must produce 0 duplicates, got: {dups:?}"
        );
    }

    #[test]
    fn generic_duplicate_detection_on_dynamic_collections() {
        let store = Store::open_in_memory().unwrap();
        let recipes: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "servings", "kind": "number"}
            ]
        }))
        .unwrap();
        let expenses: Collection = serde_json::from_value(json!({
            "name": "expenses",
            "type_name": "expense",
            "fields": [
                {"name": "vendor", "kind": "string", "required": true},
                {"name": "spent_time", "kind": "timestamp", "required": true},
                {"name": "cost", "kind": "money", "required": true}
            ]
        }))
        .unwrap();
        let scans: Collection = serde_json::from_value(json!({
            "name": "scans",
            "type_name": "scan",
            "fields": [
                {"name": "file", "kind": "reference", "collection": "blobs", "required": true},
                {"name": "label", "kind": "string"}
            ]
        }))
        .unwrap();
        store
            .register_collections(&[recipes, expenses, scans], "people/alex")
            .unwrap();

        // 1. recipes: identical normalized primary label with no timestamp/money.
        store
            .create(
                "recipes",
                Some("rc1"),
                json!({"title": "Grandma's Chili!"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "recipes",
                Some("rc2"),
                json!({"title": "  grandma's   chili ", "servings": 6}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "recipes",
                Some("rc3"),
                json!({"title": "Pasta Bake"}),
                "people/alex",
            )
            .unwrap();

        // 2. expenses: first required String (`vendor`) + UTC day (`spent_time`) + Money (`cost`).
        store
            .create(
                "expenses",
                Some("ex1"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-12T08:00:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "expenses",
                Some("ex2"),
                json!({
                    "vendor": "TRADER JOE S",
                    "spent_time": "2026-11-12T22:15:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        // Same vendor & cost on a different UTC day -> NOT a duplicate.
        store
            .create(
                "expenses",
                Some("ex3"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-13T08:00:00Z",
                    "cost": {"amount": 54.25, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();
        // Same vendor & day with a different cost -> NOT a duplicate.
        store
            .create(
                "expenses",
                Some("ex4"),
                json!({
                    "vendor": "Trader Joe's",
                    "spent_time": "2026-11-12T12:00:00Z",
                    "cost": {"amount": 19.99, "currency_code": "USD"}
                }),
                "people/alex",
            )
            .unwrap();

        // 3. scans: same blobs reference path matches; different blobs with same label do NOT.
        store
            .create(
                "scans",
                Some("sc1"),
                json!({"file": "blobs/b1", "label": "W-2"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "scans",
                Some("sc2"),
                json!({"file": "blobs/b1", "label": "Tax Form"}),
                "people/alex",
            )
            .unwrap();
        store
            .create(
                "scans",
                Some("sc3"),
                json!({"file": "blobs/b2", "label": "W-2"}),
                "people/alex",
            )
            .unwrap();

        let dups = find_duplicates(&store, 20).unwrap();
        assert_eq!(dups.len(), 3, "expected 3 duplicates, got: {dups:?}");

        let by_coll: HashMap<&str, &Duplicate> = dups
            .iter()
            .map(|d| (d.keep.collection.as_str(), d))
            .collect();
        assert_eq!(by_coll["recipes"].keep.id, "rc1");
        assert_eq!(by_coll["recipes"].drop.id, "rc2");
        assert_eq!(by_coll["expenses"].keep.id, "ex1");
        assert_eq!(by_coll["expenses"].drop.id, "ex2");
        assert_eq!(by_coll["scans"].keep.id, "sc1");
        assert_eq!(by_coll["scans"].drop.id, "sc2");

        // Generic describe uses the dynamic primary label field (`vendor`).
        let (title, _) = describe(&store, by_coll["expenses"]);
        assert!(
            title.contains("Trader Joe's"),
            "describe should use dynamic primary label field, got: {title}"
        );
    }

    #[test]
    fn dynamic_repointing_across_reference_array_and_nested_object_fields() {
        let store = Store::open_in_memory().unwrap();
        let recipes: Collection = serde_json::from_value(json!({
            "name": "recipes",
            "type_name": "recipe",
            "fields": [
                {"name": "title", "kind": "string", "required": true}
            ]
        }))
        .unwrap();
        let meal_plans: Collection = serde_json::from_value(json!({
            "name": "meal_plans",
            "type_name": "meal_plan",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "main_recipe", "kind": "reference", "collection": "recipes"},
                {"name": "side_recipes", "kind": "array", "of": {"kind": "reference", "collection": "recipes"}},
                {"name": "backup", "kind": "object", "fields": [
                    {"name": "recipe", "kind": "reference", "collection": "recipes"},
                    {"name": "note", "kind": "string"}
                ]}
            ]
        }))
        .unwrap();
        store
            .register_collections(&[recipes, meal_plans], "people/alex")
            .unwrap();

        store
            .create("recipes", Some("r1"), json!({"title": "Tacos"}), "people/alex")
            .unwrap();
        store
            .create("recipes", Some("r2"), json!({"title": "tacos!"}), "people/alex")
            .unwrap();
        store
            .create(
                "meal_plans",
                Some("mp1"),
                json!({
                    "title": "Tuesday Dinner",
                    "main_recipe": "recipes/r2",
                    "side_recipes": ["recipes/r1", "recipes/r2"],
                    "backup": {"recipe": "recipes/r2", "note": "quick fallback"}
                }),
                "people/alex",
            )
            .unwrap();

        let dups = find_duplicates(&store, 10).unwrap();
        assert_eq!(dups.len(), 1);
        let changes = merge_changes(&store, &dups[0]).unwrap();
        assert!(
            changes.contains(&Change::Update {
                path: "meal_plans/mp1".into(),
                patch: json!({
                    "main_recipe": "recipes/r1",
                    "side_recipes": ["recipes/r1"],
                    "backup": {"recipe": "recipes/r1"}
                }),
            }),
            "expected dynamic repoint across reference, array<reference>, and nested object: {changes:?}"
        );
    }

    #[test]
    fn review_with_store_flags_schema_overlaps_with_suggested_field_map() {
        let store = Store::open_in_memory().unwrap();
        let household_tasks: Collection = serde_json::from_value(json!({
            "name": "tasks",
            "type_name": "task",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "done", "kind": "bool"},
                {"name": "due_time", "kind": "timestamp"}
            ]
        }))
        .unwrap();
        store
            .register_collection(&household_tasks, "people/alex")
            .unwrap();

        let manifest: Manifest = serde_json::from_value(json!({
            "manifest_version": 1,
            "id": "chores-lite",
            "display_name": "Chores Lite",
            "version": "1.0.0",
            "permissions": ["chores:write"],
            "collections": [{
                "name": "chores",
                "type_name": "chore",
                "fields": [
                    {"name": "label", "kind": "string", "required": true},
                    {"name": "completed", "kind": "bool"},
                    {"name": "points", "kind": "number"}
                ]
            }]
        }))
        .unwrap();
        let files = Files::new();
        let notes = review_with_store(&store, &manifest, &files).unwrap();
        let overlap_note = notes
            .iter()
            .find(|n| n.message.contains("\"chores\"") && n.message.contains("\"tasks\""))
            .unwrap_or_else(|| panic!("expected overlap note, got: {notes:?}"));
        assert_eq!(overlap_note.level, "warning");
        assert!(
            overlap_note.message.contains("field_map")
                && overlap_note.message.contains("\"label\":\"title\"")
                && overlap_note.message.contains("\"completed\":\"done\""),
            "expected suggested field_map in note, got: {}",
            overlap_note.message
        );
    }
}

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
use crate::schema::Kind;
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

/// Two records that look like the same thing.
#[derive(Debug, Clone)]
pub struct Duplicate {
    pub keep: Resource,
    pub drop: Resource,
    /// Why, in plain words: "same merchant, day and total".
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

/// What makes two records of a type the same thing, or `None` for types
/// the steward leaves alone (people: merging them would merge sign-ins).
fn identity(r: &Resource) -> Option<(String, &'static str)> {
    let key = match r.collection.as_str() {
        "receipts" => {
            let merchant = text(r, "merchant");
            let purchase_day = day(r, "purchase_time");
            let total = money(r, "total")?;
            if merchant.is_empty() || purchase_day.is_empty() {
                return None;
            }
            (
                format!("{merchant}|{purchase_day}|{total}"),
                "same store, day and total",
            )
        }
        "transactions" => {
            let description = text(r, "description");
            let post_day = day(r, "post_time");
            let amount = money(r, "amount")?;
            if description.is_empty() || post_day.is_empty() {
                return None;
            }
            (
                format!("{description}|{post_day}|{amount}|{}", text(r, "account")),
                "same description, day, amount and account",
            )
        }
        "events" => {
            let title = text(r, "title");
            let start = r
                .data
                .get("start_time")
                .and_then(Value::as_str)
                .unwrap_or("");
            if title.is_empty() || start.is_empty() {
                return None;
            }
            (format!("{title}|{start}"), "same title and start time")
        }
        "places" => {
            let name = text(r, "display_name");
            if name.is_empty() {
                return None;
            }
            let addr = text(r, "address");
            if addr.is_empty() {
                (format!("{name}|"), "same name")
            } else {
                (format!("{name}|{addr}"), "same name and address")
            }
        }
        "photos" | "documents" => {
            let blob = r.data.get("blob").and_then(Value::as_str).unwrap_or("");
            if blob.is_empty() {
                return None;
            }
            (blob.to_string(), "same file")
        }
        "tasks" if r.data.get("done").and_then(Value::as_bool) != Some(true) => {
            let title = text(r, "title");
            if title.is_empty() {
                return None;
            }
            (
                format!("{title}|{}", text(r, "list")),
                "same open task on the same list",
            )
        }
        _ => return None,
    };
    Some(key)
}

/// Finds duplicate records across the steward's types. Only records with
/// the same owner are paired; the older record is kept.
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
                let Some((key, reason)) = identity(&r) else {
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

/// Updates every record that refers to `from` so it refers to `to`.
fn repoint(store: &Store, from: &str, to: &str) -> Result<Vec<Change>> {
    let target = from.split('/').next().unwrap_or("");
    let mut out = Vec::new();
    for coll in store.collections()? {
        let fields: Vec<(&str, bool)> = coll
            .fields
            .iter()
            .filter_map(|f| match &f.kind {
                Kind::Reference { collection } if collection == target => {
                    Some((f.name.as_str(), false))
                }
                Kind::Array { of } => match of.as_ref() {
                    Kind::Reference { collection } if collection == target => {
                        Some((f.name.as_str(), true))
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for (field, is_list) in fields {
            let filter = if is_list {
                format!("\"{from}\" in {field}")
            } else {
                format!("{field} == \"{from}\"")
            };
            let page = store.list(
                &coll.name,
                &ListParams {
                    filter: Some(filter),
                    max_page_size: Some(500),
                    ..Default::default()
                },
            );
            // A filter the CEL subset can't do falls back to a scan.
            let records = match page {
                Ok(p) => p.results,
                Err(_) => {
                    store
                        .list(
                            &coll.name,
                            &ListParams {
                                max_page_size: Some(500),
                                ..Default::default()
                            },
                        )?
                        .results
                }
            };
            for r in records {
                let new = match r.data.get(field) {
                    Some(Value::String(s)) if s == from => Value::String(to.into()),
                    Some(Value::Array(items)) if items.iter().any(|x| x == from) => {
                        let mut next: Vec<Value> = Vec::new();
                        for x in items {
                            let x = if x == from {
                                Value::String(to.into())
                            } else {
                                x.clone()
                            };
                            if !next.contains(&x) {
                                next.push(x);
                            }
                        }
                        Value::Array(next)
                    }
                    _ => continue,
                };
                out.push(Change::Update {
                    path: r.path(),
                    patch: json!({ field: new }),
                });
            }
        }
    }
    Ok(out)
}

/// A short title and summary for a merge, without a model.
pub fn describe(store: &Store, d: &Duplicate) -> (String, String) {
    let kind = store
        .collection(&d.keep.collection)
        .map(|c| c.type_name)
        .unwrap_or_else(|_| "record".into());
    let label = |r: &Resource| -> String {
        [
            "merchant",
            "title",
            "description",
            "display_name",
            "caption",
        ]
        .iter()
        .find_map(|f| r.data.get(*f).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| r.id.clone())
    };
    let title = format!("Merge two copies of the {kind} \"{}\"", label(&d.keep));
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
}

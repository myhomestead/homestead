//! Sample data for sandbox Homesteads: a made-up family with a few weeks of
//! photos, events, receipts and bank transactions, so apps can be built and
//! previewed against something realistic without touching real data.
//!
//! Only `people` (the sole built-in record collection) is always seeded; any
//! sample domain collection is seeded only if it is already registered on the
//! store with a compatible schema.

use std::collections::HashSet;

use base64::Engine;
use serde::Serialize;
use serde_json::json;

use crate::store::Store;
use crate::{timefmt, Error, Result};

/// A 1×1 PNG, standing in for photos and scans.
const PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[derive(Debug, Default, Serialize)]
pub struct SeedSummary {
    pub people: usize,
    pub places: usize,
    pub events: usize,
    pub receipts: usize,
    pub transactions: usize,
    pub photos: usize,
    pub documents: usize,
    pub tasks: usize,
}

fn days(n: i64) -> String {
    timefmt::after(n * 24 * 3600)
}

fn money(amount: f64) -> serde_json::Value {
    json!({"amount": amount, "currency_code": "USD"})
}

/// Fills a store with sample records for `people` and any registered sample
/// domain collections. `actor` is recorded as the writer.
pub fn seed_sample_data(store: &Store, actor: &str) -> Result<SeedSummary> {
    let mut s = SeedSummary::default();
    let registered: HashSet<String> = store
        .collections()?
        .into_iter()
        .map(|c| c.name)
        .collect();
    let has = |name: &str| registered.contains(name);

    let add = |coll: &str, id: &str, body: serde_json::Value| -> Result<()> {
        store.create(coll, Some(id), body, actor)?;
        Ok(())
    };
    let try_add = |coll: &str, id: &str, body: serde_json::Value| -> Result<bool> {
        match store.create(coll, Some(id), body, actor) {
            Ok(_) => Ok(true),
            Err(Error::InvalidArgument(_) | Error::NotFound(_)) => Ok(false),
            Err(e) => Err(e),
        }
    };

    for (id, name, role, email) in [
        ("sam", "Sam Rivera", "member", Some("sam@example.com")),
        ("maya", "Maya Rivera", "member", None),
        ("june", "Grandma June", "guest", Some("june@example.com")),
        ("lou", "Grandpa Lou", "guest", None),
    ] {
        let mut p = json!({"display_name": name, "role": role});
        if let Some(e) = email {
            p["email"] = e.into();
        }
        add("people", id, p)?;
        s.people += 1;
    }

    if has("places") {
        for (id, name, address) in [
            ("home", "Home", "12 Elm Street"),
            ("grandparents", "June and Lou's house", "88 Shore Drive"),
            ("costco", "Costco", "1000 Warehouse Way"),
            ("field", "Riverside soccer field", "Riverside Park"),
        ] {
            if try_add(
                "places",
                id,
                json!({"display_name": name, "address": address}),
            )? {
                s.places += 1;
            }
        }
    }

    if has("events") {
        let include_place = s.places > 0
            && store
                .collection("events")
                .is_ok_and(|c| c.fields.iter().any(|f| f.name == "place"));
        let mut events = vec![
            (
                "thanksgiving",
                "Thanksgiving dinner".to_string(),
                4,
                Some("grandparents"),
                vec!["people/june", "people/lou", "people/sam", "people/maya"],
            ),
            (
                "dentist",
                "Maya: dentist".to_string(),
                2,
                None,
                vec!["people/maya"],
            ),
        ];
        for week in 0..4 {
            events.push((
                ["soccer-1", "soccer-2", "soccer-3", "soccer-4"][week],
                format!("Soccer practice (week {})", week + 1),
                (week as i64) * 7 - 7,
                Some("field"),
                vec!["people/maya"],
            ));
        }
        for (id, title, day, place, attendees) in events {
            let mut e = json!({"title": title, "start_time": days(day), "attendees": attendees});
            if include_place {
                if let Some(p) = place {
                    e["place"] = format!("places/{p}").into();
                }
            }
            if try_add("events", id, e)? {
                s.events += 1;
            }
        }
    }

    let receipts = [
        ("costco-1", "Costco", -2, 214.37, "household"),
        ("costco-2", "Costco", -9, 412.88, "household"),
        ("target-1", "Target", -5, 86.19, "household"),
        ("tj-1", "Trader Joe's", -3, 64.02, "household"),
        ("tj-2", "Trader Joe's", -10, 51.75, "household"),
        ("shell-1", "Shell", -4, 48.10, "household"),
        ("pharmacy-1", "Corner Pharmacy", -6, 23.40, "household"),
        ("bookstore-1", "Riverside Books", -12, 31.99, "household"),
    ];
    if has("receipts") {
        for (id, merchant, day, amount, owner) in receipts {
            if try_add(
                "receipts",
                id,
                json!({"merchant": merchant, "purchase_time": days(day), "total": money(amount), "owner": owner}),
            )? {
                s.receipts += 1;
            }
        }
    }
    if has("transactions") {
        for (id, merchant, day, amount, owner) in receipts.into_iter().take(6) {
            if try_add(
                "transactions",
                &format!("tx-{id}"),
                json!({
                    "description": merchant.to_uppercase(),
                    "post_time": days(day + 1),
                    "amount": money(-amount),
                    "account": "Checking",
                    "owner": owner,
                }),
            )? {
                s.transactions += 1;
            }
        }
    }

    if has("photos") || has("documents") {
        let png = base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG)
            .expect("sample image");
        let pixel = store.put_blob(&png, "image/png", "household", actor)?;

        if has("photos") {
            let captions = [
                ("Maya scores!", vec!["people/maya"]),
                ("Pancake Sunday", vec!["people/maya", "people/sam"]),
                ("First frost on the garden", vec![]),
                ("Soccer team photo", vec!["people/maya"]),
                ("Sam fixing the bike", vec!["people/sam"]),
                ("Leaf pile", vec!["people/maya"]),
                ("Grandma's pie recipe", vec!["people/june"]),
                ("Movie night fort", vec!["people/maya", "people/sam"]),
                ("Library haul", vec!["people/maya"]),
                ("Sunset from the porch", vec![]),
            ];
            for (i, (caption, people)) in captions.into_iter().enumerate() {
                if try_add(
                    "photos",
                    &format!("photo-{}", i + 1),
                    json!({"blob": pixel.path, "caption": caption, "capture_time": days(-(i as i64)), "people": people}),
                )? {
                    s.photos += 1;
                }
            }
        }

        if has("documents") {
            for (id, title, kind) in [
                ("insurance-card", "Health insurance card", "card"),
                ("school-form", "Field trip permission form", "form"),
                ("warranty", "Dishwasher warranty", "warranty"),
            ] {
                if try_add(
                    "documents",
                    id,
                    json!({"title": title, "kind": kind, "blob": pixel.path}),
                )? {
                    s.documents += 1;
                }
            }
        }
    }

    if has("tasks") {
        for (id, title, list, done, assignee) in [
            ("milk", "Milk", "Groceries", false, None),
            ("eggs", "Eggs", "Groceries", true, None),
            ("apples", "Apples", "Groceries", false, None),
            (
                "trash",
                "Take out the trash",
                "Chores",
                false,
                Some("people/maya"),
            ),
            (
                "dishes",
                "Unload the dishwasher",
                "Chores",
                true,
                Some("people/maya"),
            ),
            (
                "gutters",
                "Clean the gutters",
                "Chores",
                false,
                Some("people/sam"),
            ),
        ] {
            let mut t = json!({"title": title, "list": list, "done": done});
            if let Some(a) = assignee {
                t["assignees"] = json!([a]);
            }
            if try_add("tasks", id, t)? {
                s.tasks += 1;
            }
        }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ListParams;

    #[test]
    fn seeds_a_consistent_family() {
        let store = Store::open_in_memory().unwrap();
        crate::schema::test_schemas::register_all(&store);
        store.complete_setup("Sandbox", "alex", "Alex").unwrap();
        let s = seed_sample_data(&store, "seed").unwrap();
        assert_eq!(s.people, 4);
        assert_eq!(s.photos, 10);
        assert_eq!(s.receipts, 8);
        assert_eq!(s.transactions, 6);
        let costco = store
            .list(
                "receipts",
                &ListParams {
                    filter: Some(r#"merchant == "Costco""#.into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(costco.results.len(), 2);
    }

    #[test]
    fn seeds_only_people_on_a_fresh_store() {
        let store = Store::open_in_memory().unwrap();
        store.complete_setup("Sandbox", "alex", "Alex").unwrap();
        let s = seed_sample_data(&store, "seed").unwrap();
        assert_eq!(s.people, 4);
        assert_eq!(s.places, 0);
        assert_eq!(s.events, 0);
        assert_eq!(s.receipts, 0);
        assert_eq!(s.transactions, 0);
        assert_eq!(s.photos, 0);
        assert_eq!(s.documents, 0);
        assert_eq!(s.tasks, 0);
        assert!(store.blobs(None, 50).unwrap().is_empty());
    }

    #[test]
    fn skips_event_place_refs_when_custom_places_schema_failed_to_seed() {
        let store = Store::open_in_memory().unwrap();
        let custom_places: crate::Collection = serde_json::from_value(json!({
            "name": "places",
            "type_name": "place",
            "fields": [{"name": "label", "kind": "string", "required": true}]
        }))
        .unwrap();
        store
            .register_collections(&[custom_places, crate::schema::test_schemas::events()], "test")
            .unwrap();
        store.complete_setup("Sandbox", "alex", "Alex").unwrap();
        let s = seed_sample_data(&store, "seed").unwrap();
        assert_eq!(s.places, 0);
        assert!(s.events > 0);
        let events = store.list("events", &ListParams::default()).unwrap().results;
        assert!(events.iter().all(|e| e.data.get("place").is_none()));
    }
}

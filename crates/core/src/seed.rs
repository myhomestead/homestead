//! Sample data for sandbox Homesteads: a made-up family with a few weeks of
//! photos, events, receipts and bank transactions, so apps can be built and
//! previewed against something realistic without touching real data.

use base64::Engine;
use serde::Serialize;
use serde_json::json;

use crate::store::Store;
use crate::{timefmt, Result};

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

/// Fills a store with the sample family. `actor` is recorded as the writer.
pub fn seed_sample_data(store: &Store, actor: &str) -> Result<SeedSummary> {
    let mut s = SeedSummary::default();
    let add = |coll: &str, id: &str, body: serde_json::Value| -> Result<()> {
        store.create(coll, Some(id), body, actor)?;
        Ok(())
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
        // Maya is a child: the sandbox's admin and Sam look after her, so
        // they see her personal records. Sam's stay his own.
        if id == "maya" {
            let mut guardians = vec!["people/sam".to_string()];
            if actor.starts_with("people/") {
                guardians.push(actor.to_string());
            }
            p["guardians"] = json!(guardians);
        }
        add("people", id, p)?;
        s.people += 1;
    }

    for (id, name, address) in [
        ("home", "Home", "12 Elm Street"),
        ("grandparents", "June and Lou's house", "88 Shore Drive"),
        ("costco", "Costco", "1000 Warehouse Way"),
        ("field", "Riverside soccer field", "Riverside Park"),
    ] {
        add(
            "places",
            id,
            json!({"display_name": name, "address": address}),
        )?;
        s.places += 1;
    }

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
        if let Some(p) = place {
            e["place"] = format!("places/{p}").into();
        }
        add("events", id, e)?;
        s.events += 1;
    }

    let receipts = [
        ("costco-1", "Costco", -2, 214.37, "household"),
        ("costco-2", "Costco", -9, 412.88, "household"),
        ("target-1", "Target", -5, 86.19, "household"),
        ("tj-1", "Trader Joe's", -3, 64.02, "household"),
        ("tj-2", "Trader Joe's", -10, 51.75, "household"),
        ("shell-1", "Shell", -4, 48.10, "people/sam"),
        ("pharmacy-1", "Corner Pharmacy", -6, 23.40, "people/sam"),
        ("bookstore-1", "Riverside Books", -12, 31.99, "household"),
    ];
    for (id, merchant, day, amount, owner) in receipts {
        add(
            "receipts",
            id,
            json!({"merchant": merchant, "purchase_time": days(day), "total": money(amount), "owner": owner}),
        )?;
        s.receipts += 1;
        if s.transactions < 6 {
            add(
                "transactions",
                &format!("tx-{id}"),
                json!({
                    "description": merchant.to_uppercase(),
                    "post_time": days(day + 1),
                    "amount": money(-amount),
                    "account": "Checking",
                    "owner": owner,
                }),
            )?;
            s.transactions += 1;
        }
    }

    let png = base64::engine::general_purpose::STANDARD
        .decode(PIXEL_PNG)
        .expect("sample image");
    let pixel = store.put_blob(&png, "image/png", "household", actor)?;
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
        add(
            "photos",
            &format!("photo-{}", i + 1),
            json!({"blob": pixel.path, "caption": caption, "capture_time": days(-(i as i64)), "people": people}),
        )?;
        s.photos += 1;
    }

    for (id, title, kind) in [
        ("insurance-card", "Health insurance card", "card"),
        ("school-form", "Field trip permission form", "form"),
        ("warranty", "Dishwasher warranty", "warranty"),
    ] {
        add(
            "documents",
            id,
            json!({"title": title, "kind": kind, "blob": pixel.path}),
        )?;
        s.documents += 1;
    }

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
        add("tasks", id, t)?;
        s.tasks += 1;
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
        store.complete_setup("Sandbox", "alex", "Alex").unwrap();
        let s = seed_sample_data(&store, "seed").unwrap();
        assert_eq!(s.people, 4);
        assert_eq!(s.photos, 10);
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
}

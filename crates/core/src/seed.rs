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

const SAMPLE_PATHS_KEY: &str = "starter_sample_paths";

/// Seeds realistic sample records for whichever starter apps (`documents`,
/// `grocery-list`, `recipes`, `receipts`) are currently installed, without
/// creating fake `people` records. Tracks the created record paths so
/// [`clear_starter_samples`] can remove them in one click.
pub fn seed_starter_samples(store: &Store, actor: &str) -> Result<Vec<String>> {
    let registered: HashSet<String> = store
        .collections()?
        .into_iter()
        .map(|c| c.name)
        .collect();
    let has = |name: &str| registered.contains(name);

    let mut created: Vec<String> = store
        .setting(SAMPLE_PATHS_KEY)?
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default();

    let mut try_add = |coll: &str, id: &str, body: serde_json::Value| -> Result<Option<String>> {
        let path = format!("{coll}/{id}");
        if store.get(coll, id).is_ok() {
            return Ok(Some(path));
        }
        match store.create(coll, Some(id), body, actor) {
            Ok(_) => {
                if !created.contains(&path) {
                    created.push(path.clone());
                }
                Ok(Some(path))
            }
            Err(Error::InvalidArgument(_) | Error::NotFound(_) | Error::AlreadyExists(_)) => {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    };

    if has("documents") {
        let mut medical_folder = None;
        let mut home_folder = None;
        if has("document_collections") {
            medical_folder = try_add(
                "document_collections",
                "sample-medical",
                json!({
                    "name": "Medical & Insurance",
                    "description": "Insurance cards, dental bills, and HSA receipts"
                }),
            )?;
            home_folder = try_add(
                "document_collections",
                "sample-home",
                json!({
                    "name": "Home & Warranties",
                    "description": "Appliance manuals, warranties, and receipts"
                }),
            )?;
        }

        let png = base64::engine::general_purpose::STANDARD
            .decode(PIXEL_PNG)
            .expect("sample image");
        let card_blob = store.put_blob(&png, "image/png", "household", actor)?;
        let text_receipt = store.put_blob(
            b"Cedar Creek Dental\nRoutine Exam & Cleaning\nAmount Paid: $185.00\nHSA Eligible\n",
            "text/plain",
            "household",
            actor,
        )?;
        let text_warranty = store.put_blob(
            b"Bosch 5-Year Extended Appliance Warranty\nModel SHXM78Z55N\nSerial #88412-BX\n",
            "text/plain",
            "household",
            actor,
        )?;

        let mut ins = json!({
            "title": "Family Health Insurance Card",
            "file": card_blob.path,
            "mime_type": "image/png",
            "file_name": "insurance-card.png",
            "extracted_text": "BlueCross Family Health Insurance Group 482910 Member ID BCM-9921 Primary Care Copay $25",
            "doc_type": "insurance",
            "parse_status": "parsed",
            "review_status": "confirmed",
            "summary": "Group #482910 · Member ID BCM-9921",
            "merchant_or_org": "BlueCross Family",
            "pinned_wallet": true,
            "wallet_category": "insurance",
            "tags": ["sample", "insurance"]
        });
        if let Some(ref f) = medical_folder {
            ins["collections"] = json!([f]);
        }
        try_add("documents", "sample-insurance-card", ins)?;

        let mut dental = json!({
            "title": "Annual Dental Cleaning Receipt",
            "file": text_receipt.path,
            "mime_type": "text/plain",
            "file_name": "dental-receipt-2026.txt",
            "extracted_text": "Cedar Creek Dental Routine Exam and Cleaning Amount Paid $185.00 HSA Eligible",
            "doc_type": "medical-receipt",
            "parse_status": "parsed",
            "review_status": "confirmed",
            "summary": "Routine checkup and cleaning — HSA eligible ($185)",
            "merchant_or_org": "Cedar Creek Dental",
            "document_date": days(-14),
            "amount": 185.0,
            "tax_year": 2026,
            "category": "Dental",
            "tags": ["sample", "hsa", "dental"]
        });
        if let Some(ref f) = medical_folder {
            dental["collections"] = json!([f]);
        }
        try_add("documents", "sample-dental-receipt", dental)?;

        let mut warranty = json!({
            "title": "Dishwasher 5-Year Extended Warranty",
            "file": text_warranty.path,
            "mime_type": "text/plain",
            "file_name": "bosch-warranty.txt",
            "extracted_text": "Bosch 5-Year Extended Appliance Warranty Model SHXM78Z55N Serial 88412-BX",
            "doc_type": "warranty",
            "parse_status": "parsed",
            "review_status": "confirmed",
            "summary": "Model SHXM78Z55N · expires in 45 days",
            "merchant_or_org": "Bosch Appliances",
            "action_kind": "expiration",
            "action_date": days(45),
            "action_summary": "Extended warranty expires in 45 days",
            "action_status": "open",
            "tags": ["sample", "warranty"]
        });
        if let Some(ref f) = home_folder {
            warranty["collections"] = json!([f]);
        }
        try_add("documents", "sample-warranty", warranty)?;
    }

    if has("grocery_items") {
        let mut tj = None;
        let mut costco = None;
        if has("stores") {
            tj = try_add(
                "stores",
                "sample-trader-joes",
                json!({"name": "Trader Joe's", "sort_order": 1}),
            )?;
            costco = try_add(
                "stores",
                "sample-costco",
                json!({"name": "Costco", "sort_order": 2}),
            )?;
        }
        for (id, item, aisle, qty, checked, store_ref) in [
            ("sample-oat-milk", "Oat milk", "Dairy & Alt", "2 cartons", false, tj.as_deref()),
            ("sample-apples", "Honeycrisp apples", "Produce", "6", false, tj.as_deref()),
            ("sample-sourdough", "Sourdough bread", "Bakery", "1 loaf", false, tj.as_deref()),
            ("sample-olive-oil", "Extra virgin olive oil", "Pantry", "1 bottle", false, costco.as_deref()),
            ("sample-eggs", "Free-range eggs", "Dairy & Alt", "1 dozen", true, tj.as_deref()),
        ] {
            let mut body = json!({
                "item": item,
                "aisle": aisle,
                "quantity": qty,
                "checked": checked,
            });
            if let Some(s) = store_ref {
                body["store"] = s.into();
            }
            try_add("grocery_items", id, body)?;
        }
    }

    if has("recipes") {
        let r1 = try_add(
            "recipes",
            "sample-garlic-pasta",
            json!({
                "title": "Weeknight Garlic Butter Pasta",
                "source_pointer": "Sample household recipe",
                "prep_time": "10 mins",
                "cook_time": "15 mins",
                "servings": "4 servings",
                "tags": ["weeknight", "pasta", "sample"],
                "parsed_ingredients": [
                    {"item": "spaghetti", "qty": 1.0, "unit": "lb", "raw": "1 lb spaghetti"},
                    {"item": "garlic", "qty": 6.0, "unit": "clove", "notes": "thinly sliced", "raw": "6 cloves garlic, thinly sliced"},
                    {"item": "unsalted butter", "qty": 4.0, "unit": "tbsp", "raw": "4 tbsp unsalted butter"},
                    {"item": "parmesan", "qty": 1.0, "unit": "cup", "notes": "freshly grated", "raw": "1 cup grated parmesan"},
                    {"item": "fresh basil", "qty": 1.0, "unit": "bunch", "raw": "1 bunch fresh basil"}
                ],
                "steps": [
                    "Boil spaghetti in generously salted water until al dente, reserving 1 cup of pasta water.",
                    "Gently sizzle sliced garlic in butter over medium-low heat until fragrant (about 2 minutes).",
                    "Toss pasta with garlic butter, grated parmesan, and splashes of pasta water until glossy. Top with torn basil."
                ]
            }),
        )?;
        let r2 = try_add(
            "recipes",
            "sample-lemon-salmon",
            json!({
                "title": "Sheet-Pan Lemon Herb Salmon",
                "source_pointer": "Sample household recipe",
                "prep_time": "10 mins",
                "cook_time": "18 mins",
                "servings": "4 servings",
                "tags": ["weeknight", "seafood", "sample"],
                "parsed_ingredients": [
                    {"item": "salmon fillets", "qty": 4.0, "unit": "fillet", "raw": "4 salmon fillets"},
                    {"item": "asparagus", "qty": 1.0, "unit": "bunch", "notes": "trimmed", "raw": "1 bunch asparagus, trimmed"},
                    {"item": "lemon", "qty": 2.0, "unit": "whole", "notes": "sliced", "raw": "2 lemons, sliced"},
                    {"item": "olive oil", "qty": 2.0, "unit": "tbsp", "raw": "2 tbsp olive oil"}
                ],
                "steps": [
                    "Heat oven to 400°F (205°C) and line a sheet pan with parchment.",
                    "Arrange salmon and asparagus on the pan, drizzle with olive oil, season with salt and pepper, and top with lemon slices.",
                    "Roast for 15–18 minutes until salmon flakes easily."
                ]
            }),
        )?;
        if has("cookbooks") {
            let refs: Vec<String> = [r1, r2].into_iter().flatten().collect();
            if !refs.is_empty() {
                try_add(
                    "cookbooks",
                    "sample-weeknight",
                    json!({
                        "name": "Weeknight Favorites",
                        "description": "Fast 30-minute dinners for busy evenings",
                        "recipes": refs
                    }),
                )?;
            }
        }
    }

    if has("hsa_receipts") {
        try_add(
            "hsa_receipts",
            "sample-dental-hsa",
            json!({
                "merchant": "Cedar Creek Dental",
                "service_date": days(-14),
                "amount": 185.0,
                "category": "Dental",
                "status": "Stored",
                "notes": "Sample HSA-eligible receipt"
            }),
        )?;
    }
    if has("charitable_receipts") {
        try_add(
            "charitable_receipts",
            "sample-food-bank",
            json!({
                "organization": "Community Food Bank",
                "donation_date": days(-30),
                "tax_year": 2026,
                "gift_type": "Cash",
                "source": "Self",
                "amount": 150.0,
                "status": "Unclaimed",
                "notes": "Sample charitable receipt"
            }),
        )?;
    }

    store.put_setting(
        SAMPLE_PATHS_KEY,
        &serde_json::to_string(&created).unwrap_or_else(|_| "[]".into()),
    )?;
    Ok(created)
}

/// Counts how many tracked starter sample records are currently active (not deleted).
pub fn sample_data_count(store: &Store) -> Result<usize> {
    let paths: Vec<String> = store
        .setting(SAMPLE_PATHS_KEY)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut active = 0usize;
    for p in paths {
        if let Some((coll, id)) = p.split_once('/') {
            if store.get(coll, id).is_ok_and(|r| r.delete_time.is_none()) {
                active += 1;
            }
        }
    }
    Ok(active)
}

/// Soft-deletes all tracked starter sample records and clears the marker.
pub fn clear_starter_samples(store: &Store, actor: &str) -> Result<usize> {
    let paths: Vec<String> = store
        .setting(SAMPLE_PATHS_KEY)?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut cleared = 0usize;
    for p in paths {
        if let Some((coll, id)) = p.split_once('/') {
            if store.get(coll, id).is_ok_and(|r| r.delete_time.is_none())
                && store.delete(coll, id, None, actor).is_ok()
            {
                cleared += 1;
            }
        }
    }
    store.put_setting(SAMPLE_PATHS_KEY, "[]")?;
    Ok(cleared)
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

    #[test]
    fn starter_samples_seed_count_and_clear_without_touching_real_records() {
        let store = Store::open_in_memory().unwrap();
        store.complete_setup("Test Home", "alex", "Alex").unwrap();

        // Install the starter apps using embedded example bundles.
        for app_id in ["documents", "grocery-list", "recipes", "receipts"] {
            let files: std::collections::BTreeMap<String, Vec<u8>> = crate::examples::EXAMPLES
                .iter()
                .filter(|(a, _, _)| *a == app_id)
                .map(|(_, path, body)| ((*path).to_string(), body.as_bytes().to_vec()))
                .collect();
            store.install_app(&files, "people/alex").unwrap();
        }

        let created = seed_starter_samples(&store, "people/alex").unwrap();
        assert!(created.len() >= 10, "expected >= 10 sample items, got {}", created.len());
        assert_eq!(sample_data_count(&store).unwrap(), created.len());
        assert_eq!(store.count("people").unwrap(), 1, "must not seed fake people");

        // Add a real user record and verify clearing samples leaves it intact.
        store
            .create(
                "grocery_items",
                Some("real-coffee"),
                json!({"item": "Coffee beans", "checked": false}),
                "people/alex",
            )
            .unwrap();

        let cleared = clear_starter_samples(&store, "people/alex").unwrap();
        assert_eq!(cleared, created.len());
        assert_eq!(sample_data_count(&store).unwrap(), 0);
        assert!(store.get("grocery_items", "real-coffee").unwrap().delete_time.is_none());
        assert!(store.get("grocery_items", "sample-oat-milk").unwrap().delete_time.is_some());
    }
}

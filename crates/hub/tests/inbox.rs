//! Integration tests for Task 20: Universal Household Inbox & Local Watched Folder.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::Engine;
use homestead_core::Store;
use homestead_hub::{inbox, router_shared, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(
    app: &axum::Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let res = app.clone().oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s.as_bytes())
}

#[tokio::test]
async fn inbox_routes_executes_undoes_and_watches_local_folder() {
    let store = Store::open_in_memory().unwrap();
    let setup = store.complete_setup("Ellis", "alex", "Alex").unwrap();
    let admin = setup.token;

    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let app = router_shared(hub.clone());

    // Install two apps with declarative `inbox` handlers:
    // 1. `notes-inbox` (accepts text/*)
    // 2. `pdf-vault` (accepts application/pdf)
    let notes_manifest = json!({
        "manifest_version": 1,
        "id": "notes-inbox",
        "display_name": "Notes",
        "version": "1.0.0",
        "schema_version": 1,
        "collections": [{
            "name": "notes",
            "type_name": "note",
            "id_prefix": "nt",
            "fields": [{"name": "body", "kind": "string", "required": true}]
        }],
        "permissions": ["notes:write"],
        "handlers": [{
            "id": "ingest",
            "file": "ingest.js",
            "inbox": {
                "description": "Quick household text notes and reminders",
                "mime_types": ["text/*"],
                "examples": ["buy milk", "call plumber"]
            }
        }]
    });
    let notes_js = r#"
function run(event) {
    const text = (event.input && event.input.text) || "empty";
    return homestead.records.create("notes", { body: text });
}
"#;
    let (st, res) = call(
        &app,
        Method::POST,
        "/v1/apps:install",
        Some(&admin),
        Some(json!({
            "files": {
                "manifest.json": b64(&notes_manifest.to_string()),
                "ingest.js": b64(notes_js)
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");

    let pdf_manifest = json!({
        "manifest_version": 1,
        "id": "pdf-vault",
        "display_name": "PDF Vault",
        "version": "1.0.0",
        "schema_version": 1,
        "collections": [{
            "name": "vault_docs",
            "type_name": "vault_doc",
            "id_prefix": "vd",
            "fields": [
                {"name": "title", "kind": "string", "required": true},
                {"name": "file", "kind": "reference", "collection": "blobs", "required": true}
            ]
        }],
        "permissions": ["vault_docs:write", "blobs:read"],
        "handlers": [{
            "id": "ingest-pdf",
            "file": "ingest.js",
            "inbox": {
                "description": "Scanned PDF bills and documents",
                "mime_types": ["application/pdf"],
                "examples": ["dentist-bill.pdf"]
            }
        }]
    });
    let pdf_js = r#"
function run(event) {
    const title = (event.input && event.input.file_name) || "Document";
    const file = event.input && event.input.blob;
    return homestead.records.create("vault_docs", { title, file });
}
"#;
    let (st, res) = call(
        &app,
        Method::POST,
        "/v1/apps:install",
        Some(&admin),
        Some(json!({
            "files": {
                "manifest.json": b64(&pdf_manifest.to_string()),
                "ingest.js": b64(pdf_js)
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res}");

    // 1. Handlers discovery returns both apps
    let (st, handlers) = call(&app, Method::GET, "/v1/inbox/handlers", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(handlers["results"].as_array().unwrap().len(), 2);

    // 2. Submit plain text → deterministically routes to `notes-inbox` (only text/* handler)
    let (st, item) = call(
        &app,
        Method::POST,
        "/v1/inbox",
        Some(&admin),
        Some(json!({"text": "Pick up organic oat milk"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{item}");
    assert_eq!(item["status"], "routed", "{item}");
    assert_eq!(item["routed_app"], "notes-inbox");
    let created = item["created_records"].as_array().unwrap();
    assert_eq!(created.len(), 1);
    let note_path = created[0].as_str().unwrap().to_string();

    // 3. 1-click Undo soft-deletes the created record
    let inbox_id = item["id"].as_str().unwrap().to_string();
    let (st, undone) = call(
        &app,
        Method::POST,
        &format!("/v1/inbox/{inbox_id}:undo"),
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undone}");
    assert_eq!(undone["status"], "undone");
    let (st, list_notes) = call(&app, Method::GET, "/v1/notes", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_notes["results"].as_array().unwrap().is_empty());
    assert!(note_path.starts_with("notes/"));

    // 4. Raw Shortcut-style PDF upload → deterministically routes to `pdf-vault`
    let raw_req = Request::builder()
        .method(Method::POST)
        .uri("/v1/inbox?file_name=dentist-bill.pdf&source=shortcut")
        .header(header::AUTHORIZATION, format!("Bearer {admin}"))
        .header(header::CONTENT_TYPE, "application/pdf")
        .body(Body::from("%PDF-1.4 sample"))
        .unwrap();
    let raw_res = app.clone().oneshot(raw_req).await.unwrap();
    assert_eq!(raw_res.status(), StatusCode::OK);
    let pdf_item: Value =
        serde_json::from_slice(&raw_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pdf_item["status"], "routed");
    assert_eq!(pdf_item["routed_app"], "pdf-vault");
    assert_eq!(pdf_item["created_records"].as_array().unwrap().len(), 1);

    // 5. Watched folder ingests a dropped PDF and moves it to Processed/
    let watch_dir = std::env::temp_dir().join(format!(
        "homestead-watch-{}",
        homestead_core::ids::random(10)
    ));
    std::fs::create_dir_all(&watch_dir).unwrap();
    std::fs::write(watch_dir.join("tax-2026.pdf"), b"%PDF-1.4 tax form").unwrap();
    std::fs::write(watch_dir.join(".DS_Store"), b"ignored").unwrap();

    let (st, settings) = call(
        &app,
        Method::PATCH,
        "/v1/homestead/inbox-settings",
        Some(&admin),
        Some(json!({
            "watched_folder_enabled": true,
            "watched_folder_path": watch_dir.to_string_lossy()
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{settings}");
    assert_eq!(settings["folder_exists"], true);

    let count = inbox::scan_watched_folder_once(&hub).unwrap();
    assert_eq!(count, 1);
    assert!(!watch_dir.join("tax-2026.pdf").exists());
    assert!(watch_dir.join("Processed").join("tax-2026.pdf").exists());
    assert!(watch_dir.join(".DS_Store").exists());

    // Second scan does not re-ingest
    assert_eq!(inbox::scan_watched_folder_once(&hub).unwrap(), 0);
    let (st, docs) = call(&app, Method::GET, "/v1/vault_docs", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(docs["results"].as_array().unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(&watch_dir);
}

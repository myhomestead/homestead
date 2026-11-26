//! Integration tests for Task 19: Global FTS5 Search (`GET /v1/search`) and
//! Household Assistant MCP (persistent tiered grants, `PATCH /v1/agent-connections/{id}`,
//! `search_records`, `get_record`, `read_blob`, `list_links`, `create_record`, `update_record`).

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::Engine;
use homestead_core::Store;
use homestead_hub::{router, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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

async fn mcp_call(app: &axum::Router, token: &str, name: &str, arguments: Value) -> (bool, Value) {
    let (status, res) = call(
        app,
        Method::POST,
        "/mcp",
        Some(token),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mcp http error: {res}");
    let is_error = res["result"]["isError"].as_bool().unwrap_or(false);
    let text = res["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (is_error, parsed)
}

#[tokio::test]
async fn global_search_and_tiered_assistant_mcp() {
    let store = Store::open_in_memory().unwrap();
    let setup = store.complete_setup("Ellis", "alex", "Alex").unwrap();
    let admin = setup.token;

    // Register two household collections: grocery_items & receipts
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let app = router(hub);

    let (st, _) = call(
        &app,
        Method::POST,
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "grocery_items",
            "type_name": "grocery_item",
            "id_prefix": "gr",
            "fields": [
                {"name": "item", "kind": "string", "required": true},
                {"name": "aisle", "kind": "string"},
                {"name": "checked", "kind": "bool"}
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &app,
        Method::POST,
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "receipts",
            "type_name": "receipt",
            "id_prefix": "rc",
            "fields": [
                {"name": "store", "kind": "string", "required": true},
                {"name": "notes", "kind": "string"},
                {"name": "file", "kind": "reference", "collection": "blobs"}
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Upload a text blob and seed records + link
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/blobs")
        .header(header::AUTHORIZATION, format!("Bearer {admin}"))
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("Costco Pharmacy HSA Receipt: $48.20"))
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let blob: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let blob_path = blob["path"].as_str().unwrap().to_string();

    let (st, gr) = call(
        &app,
        Method::POST,
        "/v1/grocery_items?id=milk",
        Some(&admin),
        Some(json!({"item": "Organic Oat Milk", "aisle": "Dairy", "checked": false})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gr}");

    let (st, rc) = call(
        &app,
        Method::POST,
        "/v1/receipts?id=dental",
        Some(&admin),
        Some(json!({"store": "Costco Pharmacy", "notes": "HSA dental rinse", "file": blob_path})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rc}");

    // 1. Admin HTTP search works across collections
    let (st, search) = call(&app, Method::GET, "/v1/search?q=Costco", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(search["results"].as_array().unwrap().len(), 1);
    assert_eq!(search["results"][0]["path"], "receipts/dental");

    // 2. Register an OAuth MCP assistant and grant:
    //    - direct write on `grocery_items`
    //    - read & propose on `receipts`
    //    - blobs_read = true, persistent (read_seconds = null)
    let (st, reg) = call(
        &app,
        Method::POST,
        "/oauth/register",
        None,
        Some(json!({
            "client_name": "Claude Desktop",
            "redirect_uris": ["http://localhost:9999/cb"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg}");
    let client_id = reg["client_id"].as_str().unwrap().to_string();
    let verifier = "v".repeat(50);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let auth_req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "/oauth/authorize?response_type=code&client_id={client_id}&redirect_uri=http%3A%2F%2Flocalhost%3A9999%2Fcb&code_challenge={challenge}&code_challenge_method=S256&scope=build"
        ))
        .body(Body::empty())
        .unwrap();
    let auth_res = app.clone().oneshot(auth_req).await.unwrap();
    assert_eq!(auth_res.status(), StatusCode::FOUND);
    let loc = auth_res.headers().get(header::LOCATION).unwrap().to_str().unwrap();
    let req_id = loc.rsplit('/').next().unwrap();

    let (st, approved) = call(
        &app,
        Method::POST,
        &format!("/v1/oauth-requests/{req_id}:approve"),
        Some(&admin),
        Some(json!({
            "write": ["grocery_items"],
            "propose": ["receipts"],
            "blobs_read": true,
            "include_builder": false,
            "read_seconds": null
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    let redirect_uri = approved["redirect_uri"].as_str().unwrap();
    let code = redirect_uri
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();

    let form = format!(
        "grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=http%3A%2F%2Flocalhost%3A9999%2Fcb&code_verifier={verifier}"
    );
    let tok_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/oauth/token")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok_res.status(), StatusCode::OK);
    let tok_val: Value =
        serde_json::from_slice(&tok_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let agent_token = tok_val["access_token"].as_str().unwrap().to_string();

    // 3. Test MCP tools: search_records, get_record, read_blob, create_record, update_record
    let (err, found) = mcp_call(&app, &agent_token, "search_records", json!({"query": "dental"})).await;
    assert!(!err, "{found}");
    assert_eq!(found["results"].as_array().unwrap().len(), 1);
    assert_eq!(found["results"][0]["path"], "receipts/dental");

    let (err, rec) = mcp_call(&app, &agent_token, "get_record", json!({"path": "receipts/dental"})).await;
    assert!(!err, "{rec}");
    assert_eq!(rec["record"]["store"], "Costco Pharmacy");

    let (err, blob_out) = mcp_call(&app, &agent_token, "read_blob", json!({"blob": blob_path})).await;
    assert!(!err, "{blob_out}");
    assert_eq!(blob_out["encoding"], "utf-8");
    assert!(blob_out["text"].as_str().unwrap().contains("$48.20"));

    // Direct write succeeds on grocery_items
    let (err, created) = mcp_call(
        &app,
        &agent_token,
        "create_record",
        json!({"collection": "grocery_items", "body": {"item": "Sourdough Bread", "aisle": "Bakery", "checked": false}}),
    )
    .await;
    assert!(!err, "{created}");
    let bread_path = created["path"].as_str().unwrap().to_string();

    let (err, updated) = mcp_call(
        &app,
        &agent_token,
        "update_record",
        json!({"path": bread_path, "patch": {"checked": true}}),
    )
    .await;
    assert!(!err, "{updated}");
    assert_eq!(updated["checked"], true);

    // Direct write is denied on propose-only `receipts` with an actionable hint
    let (err, denied) = mcp_call(
        &app,
        &agent_token,
        "create_record",
        json!({"collection": "receipts", "body": {"store": "Target"}}),
    )
    .await;
    assert!(err);
    assert!(denied.as_str().unwrap().contains("propose_changes"));

    // 4. PATCH /v1/agent-connections/{id} updates permissions live without reconnecting
    let (st, conns) = call(&app, Method::GET, "/v1/agent-connections", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    let conn_id = conns["results"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(conns["results"][0]["blobs_read"], true);
    assert_eq!(conns["results"][0]["include_builder"], false);

    let (st, patched) = call(
        &app,
        Method::PATCH,
        &format!("/v1/agent-connections/{conn_id}"),
        Some(&admin),
        Some(json!({
            "read": ["grocery_items"],
            "write": [],
            "propose": [],
            "blobs_read": false,
            "include_builder": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["blobs_read"], false);
    assert_eq!(patched["include_builder"], true);

    // Now grocery_items write and read_blob are immediately revoked!
    let (err, _) = mcp_call(&app, &agent_token, "read_blob", json!({"blob": blob_path})).await;
    assert!(err);
    let (err, _) = mcp_call(
        &app,
        &agent_token,
        "create_record",
        json!({"collection": "grocery_items", "body": {"item": "Eggs"}}),
    )
    .await;
    assert!(err);
}

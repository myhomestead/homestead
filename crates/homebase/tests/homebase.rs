use axum::body::Body;
use axum::http::{Request, StatusCode};
use homestead_core::{Edition, Store};
use homebase_server::{Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(
    router: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let req = match body {
        Some(v) => b
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn homebase_edition_serves_aep_openapi_tokens_and_data_mcp_without_app_platform() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new_with_edition(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-code-123".into()),
            sandbox: None,
            local_key: None,
        },
        Edition::Homebase,
    )
    .unwrap();
    let router = homebase_server::router(hub);

    // 1. Capabilities endpoint identifies standalone Homebase edition cleanly.
    let (status, caps) = call(&router, "GET", "/v1/capabilities", None, None).await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    assert_eq!(caps["edition"], "homebase");
    assert_eq!(caps["features"]["apps"], false);
    assert_eq!(caps["features"]["registry"], false);
    assert_eq!(caps["features"]["sandboxes"], false);
    assert_eq!(caps["features"]["surfaces"], false);
    assert_eq!(caps["features"]["openapi"], true);
    assert_eq!(caps["features"]["mcp"], true);
    assert_eq!(caps["features"]["ai"], true);
    assert_eq!(caps["features"]["remote_control"], true);

    // 2. Setup admin and confirm app-platform routes are NOT mounted.
    let (status, setup) = call(
        &router,
        "POST",
        "/v1/homestead:setup",
        None,
        Some(json!({
            "setup_code": "setup-code-123",
            "homestead_name": "Dev Homebase",
            "admin_id": "alex",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    for blocked in ["/v1/registry", "/v1/sandboxes", "/v1/shares", "/v1/examples"] {
        let (st, _) = call(&router, "GET", blocked, Some(&admin), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{blocked} should be 404 in Homebase");
    }

    // 3. Create dynamic collection via MCP `create_schema` and verify Homebase MCP toolset.
    let (status, init) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "homebase");

    let (status, list) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"describe_homebase"));
    assert!(tool_names.contains(&"create_schema"));
    assert!(tool_names.contains(&"search_records"));
    assert!(!tool_names.contains(&"create_sandbox"));
    assert!(!tool_names.contains(&"list_registry_apps"));

    let (status, created_schema) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "create_schema",
                "arguments": {
                    "name": "tasks",
                    "type_name": "task",
                    "id_prefix": "tk",
                    "description": "Personal tasks",
                    "fields": [
                        { "name": "title", "kind": "string", "required": true },
                        { "name": "done", "kind": "bool" }
                    ]
                }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created_schema}");
    assert_eq!(created_schema["result"]["isError"], false, "{created_schema}");

    // Sandbox tool call is rejected cleanly in Homebase edition.
    let (status, denied) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "create_sandbox", "arguments": {} }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert_eq!(denied["result"]["isError"], true);

    // 4. Issue a scoped external client token, write records, batchGet, verify OpenAPI, and 1-click Undo!
    let (status, _) = call(
        &router,
        "POST",
        "/v1/apps?id=next-frontend",
        Some(&admin),
        Some(json!({ "display_name": "Next.js Frontend", "scopes": ["tasks:write"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, tok_res) = call(
        &router,
        "POST",
        "/v1/apps/next-frontend:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tok_res}");
    let app_token = tok_res["token"].as_str().unwrap();

    let (status, t1) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-one",
        Some(app_token),
        Some(json!({ "title": "Ship Homebase", "done": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{t1}");

    let (status, batch) = call(
        &router,
        "POST",
        "/v1/tasks:batchGet",
        Some(app_token),
        Some(json!({ "paths": ["tasks/tk-one"] })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{batch}");
    assert_eq!(batch["results"][0]["title"], "Ship Homebase");

    let (status, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        spec["components"]["schemas"]["Task"]["x-aep-resource"]["plural"],
        "tasks"
    );

    // 1-click Undo reverts the external client's writes cleanly.
    let (status, undo) = call(
        &router,
        "POST",
        "/v1/apps/next-frontend:undoChanges",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{undo}");
    let (status, after) = call(&router, "GET", "/v1/tasks", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(after["results"].as_array().unwrap().is_empty());

    // 5. Update and delete schemas via REST (`PATCH/DELETE /v1/types/{name}`) and MCP (`update_schema`, `delete_schema`).
    let (status, patched) = call(
        &router,
        "PATCH",
        "/v1/types/tasks",
        Some(&admin),
        Some(json!({
            "description": "Updated personal tasks",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "done", "kind": "bool" },
                { "name": "priority", "kind": "enum", "values": ["low", "high"] }
            ]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert_eq!(patched["description"], "Updated personal tasks");
    assert_eq!(patched["fields"].as_array().unwrap().len(), 3);

    let (status, mcp_upd) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "update_schema",
                "arguments": { "name": "tasks", "description": "MCP updated tasks" }
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mcp_upd}");
    assert_eq!(mcp_upd["result"]["isError"], false, "{mcp_upd}");

    let (status, got_type) = call(&router, "GET", "/v1/types/tasks", Some(&admin), None).await;
    assert_eq!(status, StatusCode::OK, "{got_type}");
    assert_eq!(got_type["description"], "MCP updated tasks");

    // Delete via MCP `delete_schema` works cleanly once empty, and refuses built-in `people`.
    let (status, mcp_del) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "delete_schema", "arguments": { "name": "tasks" } }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{mcp_del}");
    assert_eq!(mcp_del["result"]["isError"], false, "{mcp_del}");

    let (status, gone) = call(&router, "GET", "/v1/types/tasks", Some(&admin), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{gone}");

    let (status, ref_people) = call(&router, "DELETE", "/v1/types/people?force=true", Some(&admin), None).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{ref_people}");
}

#[tokio::test]
async fn aep_expand_and_links_api_respects_permissions_and_bounds() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new_with_edition(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-exp-123".into()),
            sandbox: None,
            local_key: None,
        },
        Edition::Homebase,
    )
    .unwrap();
    let router = homebase_server::router(hub);

    // 1. Setup admin
    let (status, setup) = call(
        &router,
        "POST",
        "/v1/homestead:setup",
        None,
        Some(json!({
            "setup_code": "setup-exp-123",
            "homestead_name": "Expand Homebase",
            "admin_id": "alex",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    // 2. Register collections: documents -> receipts -> notes (with refs + array refs + blob ref)
    for spec in [
        json!({
            "name": "documents",
            "type_name": "document",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "file", "kind": "reference", "collection": "blobs" }
            ]
        }),
        json!({
            "name": "receipts",
            "type_name": "receipt",
            "fields": [
                { "name": "merchant", "kind": "string", "required": true },
                { "name": "document", "kind": "reference", "collection": "documents" }
            ]
        }),
        json!({
            "name": "notes",
            "type_name": "note",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "author", "kind": "reference", "collection": "people" },
                { "name": "receipt", "kind": "reference", "collection": "receipts" },
                { "name": "watchers", "kind": "array", "of": { "kind": "reference", "collection": "people" } }
            ]
        }),
    ] {
        let (st, res) = call(&router, "POST", "/v1/types", Some(&admin), Some(spec)).await;
        assert_eq!(st, StatusCode::OK, "{res}");
    }

    // 3. Upload a blob
    let blob_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "text/plain")
        .body(Body::from("hello receipt pdf"))
        .unwrap();
    let blob_res = router.clone().oneshot(blob_req).await.unwrap();
    assert_eq!(blob_res.status(), StatusCode::OK);
    let blob_bytes = blob_res.into_body().collect().await.unwrap().to_bytes();
    let blob_json: Value = serde_json::from_slice(&blob_bytes).unwrap();
    let blob_path = blob_json["path"].as_str().unwrap().to_string();

    // 4. Seed records & cross-record link via POST /v1/links
    let (st, _) = call(
        &router,
        "POST",
        "/v1/documents?id=doc-1",
        Some(&admin),
        Some(json!({ "title": "Hardware Invoice", "file": blob_path })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/receipts?id=rc-1",
        Some(&admin),
        Some(json!({ "merchant": "Acme Hardware", "document": "documents/doc-1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/notes?id=nt-1",
        Some(&admin),
        Some(json!({
            "title": "Deck repair",
            "author": "people/alex",
            "receipt": "receipts/rc-1",
            "watchers": ["people/alex"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, link_created) = call(
        &router,
        "POST",
        "/v1/links",
        Some(&admin),
        Some(json!({
            "from_path": "notes/nt-1",
            "relation": "from_document",
            "to_path": "documents/doc-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{link_created}");
    assert_eq!(link_created["relation"], "from_document");

    // 5. GET /v1/notes?expand=author,receipt.document,links:from_document
    let (st, listed) = call(
        &router,
        "GET",
        "/v1/notes?expand=author,receipt.document,links:from_document",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{listed}");
    // Original record stays canonical AEP-122 string (unmutated)
    assert_eq!(listed["results"][0]["author"], "people/alex");
    assert_eq!(listed["results"][0]["receipt"], "receipts/rc-1");
    // Side-loaded deduplicated included map has depth-1 + depth-2 + link targets
    assert_eq!(listed["included"]["people/alex"]["display_name"], "Alex");
    assert_eq!(listed["included"]["receipts/rc-1"]["merchant"], "Acme Hardware");
    assert_eq!(listed["included"]["documents/doc-1"]["title"], "Hardware Invoice");
    // Links map populated
    assert_eq!(
        listed["links"]["notes/nt-1"][0]["to_path"],
        "documents/doc-1"
    );

    // 6. POST /v1/documents:batchGet with JSON body expand=["file"] expands blob metadata!
    let (st, batch) = call(
        &router,
        "POST",
        "/v1/documents:batchGet",
        Some(&admin),
        Some(json!({
            "paths": ["documents/doc-1"],
            "expand": ["file"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{batch}");
    assert_eq!(batch["included"][&blob_path]["content_type"], "text/plain");
    assert_eq!(batch["included"][&blob_path]["size_bytes"], 17);

    // 7. Depth > 2 rejected with 400 InvalidArgument
    let (st, err) = call(
        &router,
        "GET",
        "/v1/notes?expand=receipt.document.file",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    // 8. Permission omission: token with only `notes:read` and `receipts:read` cannot see `people` or `documents`
    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=limited-reader",
        Some(&admin),
        Some(json!({
            "display_name": "Limited Reader",
            "scopes": ["notes:read", "receipts:read"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, tok) = call(
        &router,
        "POST",
        "/v1/apps/limited-reader:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let limited = tok["token"].as_str().unwrap();

    let (st, scoped_list) = call(
        &router,
        "GET",
        "/v1/notes?expand=author,receipt.document,links:*",
        Some(limited),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{scoped_list}");
    assert_eq!(scoped_list["results"].as_array().unwrap().len(), 1);
    // receipts/rc-1 IS included, while people/alex and documents/doc-1 are silently omitted!
    assert!(scoped_list["included"].get("receipts/rc-1").is_some());
    assert!(scoped_list["included"].get("people/alex").is_none());
    assert!(scoped_list["included"].get("documents/doc-1").is_none());
    assert!(scoped_list["links"]["notes/nt-1"]
        .as_array()
        .unwrap()
        .is_empty());

    // 9. GET /v1/links and DELETE /v1/links
    let (st, links_res) = call(
        &router,
        "GET",
        "/v1/links?path=notes/nt-1&relation=from_document",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{links_res}");
    assert_eq!(links_res["results"].as_array().unwrap().len(), 1);

    let (st, del_res) = call(
        &router,
        "DELETE",
        "/v1/links?from_path=notes/nt-1&relation=from_document&to_path=documents/doc-1",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del_res}");
    assert_eq!(del_res["deleted"], true);

    let (st, links_after) = call(
        &router,
        "GET",
        "/v1/links?path=notes/nt-1",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(links_after["results"].as_array().unwrap().is_empty());

    // 10. OpenAPI documents `/v1/links` and `expand` query parameter
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["paths"].get("/v1/links").is_some());
    let note_list_params = spec["paths"]["/v1/notes"]["get"]["parameters"]
        .as_array()
        .unwrap();
    assert!(note_list_params.iter().any(|p| p["name"] == "expand"));
}

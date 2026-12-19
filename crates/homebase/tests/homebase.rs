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

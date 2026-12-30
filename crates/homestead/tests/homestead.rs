use axum::body::Body;
use axum::http::{Request, StatusCode};
use homestead_core::Store;
use homestead_server::{Config, Hub};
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
async fn homestead_edition_serves_aep_openapi_tokens_and_data_mcp_without_app_platform() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-code-123".into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_server::router(hub);

    // 1. Capabilities endpoint identifies Homestead BaaS features cleanly.
    let (status, caps) = call(&router, "GET", "/v1/capabilities", None, None).await;
    assert_eq!(status, StatusCode::OK, "{caps}");
    assert_eq!(caps["edition"], "homestead");
    assert_eq!(caps["features"]["openapi"], true);
    assert_eq!(caps["features"]["mcp"], true);
    assert_eq!(caps["features"]["ai"], true);
    assert_eq!(caps["features"]["realtime"], true);
    assert_eq!(caps["features"]["hooks"], true);
    assert_eq!(caps["features"]["actions"], true);

    // 2. Setup admin and confirm app-platform routes are NOT mounted.
    let (status, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-code-123",
            "homestead_name": "Dev Homestead",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    for blocked in ["/v1/registry", "/v1/sandboxes", "/v1/shares", "/v1/examples"] {
        let (st, _) = call(&router, "GET", blocked, Some(&admin), None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{blocked} should be 404 in Homestead");
    }

    // 3. Create dynamic collection via MCP `create_schema` and verify Homestead MCP toolset.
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
    assert_eq!(init["result"]["serverInfo"]["name"], "homestead");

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
    assert!(tool_names.contains(&"describe_homestead"));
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

    // Sandbox tool call is rejected cleanly in Homestead edition.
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
        Some(json!({ "title": "Ship Homestead", "done": false })),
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
    assert_eq!(batch["results"][0]["title"], "Ship Homestead");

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

    let (status, ref_users) = call(&router, "DELETE", "/v1/types/users?force=true", Some(&admin), None).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{ref_users}");
}

#[tokio::test]
async fn aep_expand_and_links_api_respects_permissions_and_bounds() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-exp-123".into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_server::router(hub);

    // 1. Setup admin
    let (status, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-exp-123",
            "homestead_name": "Expand Homestead",
            "email": "alex@example.com",
            "password": "strong-password-123",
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
                { "name": "author", "kind": "reference", "collection": "users" },
                { "name": "receipt", "kind": "reference", "collection": "receipts" },
                { "name": "watchers", "kind": "array", "of": { "kind": "reference", "collection": "users" } }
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
        "/v1/users?id=alex",
        Some(&admin),
        Some(json!({ "display_name": "Alex" })),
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
            "author": "users/alex",
            "receipt": "receipts/rc-1",
            "watchers": ["users/alex"]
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
    assert_eq!(listed["results"][0]["author"], "users/alex");
    assert_eq!(listed["results"][0]["receipt"], "receipts/rc-1");
    // Side-loaded deduplicated included map has depth-1 + depth-2 + link targets
    assert_eq!(listed["included"]["users/alex"]["display_name"], "Alex");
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
    // receipts/rc-1 IS included, while users/alex and documents/doc-1 are silently omitted!
    assert!(scoped_list["included"].get("receipts/rc-1").is_some());
    assert!(scoped_list["included"].get("users/alex").is_none());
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

#[tokio::test]
async fn policy_engine_cel_rules_propose_scopes_and_agent_detection() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-pol-123".into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_server::router(hub);

    // 1. Setup admin
    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-pol-123",
            "homestead_name": "Policy Homestead",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    // 2. Invalid CEL policy is rejected with 400 (read.require_proposal is disallowed, unknown root disallowed).
    let (st, bad_pol) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "badcoll",
            "type_name": "bad",
            "fields": [{ "name": "title", "kind": "string", "required": true }],
            "policy": { "read": { "require_proposal": "true" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_pol}");

    // 3. Create `expenses` with rich CEL policy:
    // - read.allow: hide `secret == true` rows from non-admins
    // - create.require_proposal: agents must propose creating expenses over 500
    // - update.require_proposal: agents must propose changing `status`
    // - delete.require_proposal: agents must propose all deletes
    let (st, created) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "expenses",
            "type_name": "expense",
            "fields": [
                { "name": "merchant", "kind": "string", "required": true },
                { "name": "amount", "kind": "number", "required": true },
                { "name": "status", "kind": "enum", "values": ["draft", "approved"] },
                { "name": "note", "kind": "string" },
                { "name": "secret", "kind": "bool" }
            ],
            "policy": {
                "read": { "allow": "actor.role == \"admin\" || record.secret != true" },
                "create": { "require_proposal": "actor.is_agent && input.amount > 500" },
                "update": { "require_proposal": "actor.is_agent && changed_fields.contains(\"status\")" },
                "delete": { "require_proposal": "actor.is_agent" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    assert_eq!(created["policy"]["delete"]["require_proposal"], "actor.is_agent");

    // OpenAPI documents CollectionPolicy and VerbPolicy schemas.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["components"]["schemas"].get("CollectionPolicy").is_some());
    assert!(spec["components"]["schemas"].get("VerbPolicy").is_some());

    // Seed three expenses as admin: two visible, one secret.
    for (id, merchant, amount, secret) in [
        ("ex-1", "Coffee", 12, false),
        ("ex-2", "Secret Gift", 250, true),
        ("ex-3", "Groceries", 85, false),
    ] {
        let (st, r) = call(
            &router,
            "POST",
            &format!("/v1/expenses?id={id}"),
            Some(&admin),
            Some(json!({
                "merchant": merchant,
                "amount": amount,
                "status": "draft",
                "secret": secret
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{r}");
    }

    // 4. Create three scoped clients:
    // - `proposer` (`expenses:propose`, client_kind="app")
    // - `frontend-app` (`expenses:write`, client_kind="app")
    // - `finance-agent` (`expenses:write`, client_kind="agent")
    let mut tokens = std::collections::HashMap::new();
    for (id, kind, scopes) in [
        ("proposer", "app", json!(["expenses:propose"])),
        ("frontend-app", "app", json!(["expenses:write"])),
        ("finance-agent", "agent", json!(["expenses:write"])),
    ] {
        let (st, app) = call(
            &router,
            "POST",
            &format!("/v1/apps?id={id}"),
            Some(&admin),
            Some(json!({ "display_name": id, "scopes": scopes, "client_kind": kind })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{app}");
        assert_eq!(app["client_kind"], kind);
        let (st, tok) = call(
            &router,
            "POST",
            &format!("/v1/apps/{id}:issueToken"),
            Some(&admin),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{tok}");
        tokens.insert(id, tok["token"].as_str().unwrap().to_string());
    }
    let proposer_tok = &tokens["proposer"];
    let app_tok = &tokens["frontend-app"];
    let agent_tok = &tokens["finance-agent"];

    // 5. `read.allow` filters out secret row on LIST (with pagination) and hides it with 404 on GET.
    let (st, page1) = call(
        &router,
        "GET",
        "/v1/expenses?max_page_size=1",
        Some(app_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page1}");
    assert_eq!(page1["results"].as_array().unwrap().len(), 1);
    let next_token = page1["next_page_token"].as_str().expect("page 2 token");
    let (st, page2) = call(
        &router,
        "GET",
        &format!("/v1/expenses?max_page_size=1&page_token={next_token}"),
        Some(app_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{page2}");
    assert_eq!(page2["results"].as_array().unwrap().len(), 1);
    assert!(
        page2.get("next_page_token").is_none() || page2["next_page_token"].is_null(),
        "only 2 non-secret records exist: {page2}"
    );
    let seen_ids: Vec<&str> = [
        page1["results"][0]["id"].as_str().unwrap(),
        page2["results"][0]["id"].as_str().unwrap(),
    ]
    .into_iter()
    .collect();
    assert!(!seen_ids.contains(&"ex-2"), "secret row leaked: {seen_ids:?}");

    let (st, _) = call(&router, "GET", "/v1/expenses/ex-2", Some(app_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "denied read.allow must return 404");
    let (st, secret_rec) = call(&router, "GET", "/v1/expenses/ex-2", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{secret_rec}");

    // 6. `:propose` scope allows reads and stages AEP-151 Operations (202 Accepted) on writes.
    let (st, prop_list) = call(&router, "GET", "/v1/expenses", Some(proposer_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{prop_list}");
    assert_eq!(prop_list["results"].as_array().unwrap().len(), 2);

    let (st, prop_create) = call(
        &router,
        "POST",
        "/v1/expenses?id=ex-prop",
        Some(proposer_tok),
        Some(json!({ "merchant": "Tea", "amount": 5 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{prop_create}");
    assert_eq!(prop_create["done"], false);
    assert!(prop_create["path"].as_str().unwrap().starts_with("operations/"));
    assert!(prop_create["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .starts_with("proposals/"));

    let (st, prop_patch) = call(
        &router,
        "PATCH",
        "/v1/expenses/ex-1",
        Some(proposer_tok),
        Some(json!({ "note": "proposed note" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{prop_patch}");
    assert_eq!(prop_patch["done"], false);

    // 7. `client_kind: "app"` vs `client_kind: "agent"` with `expenses:write`:
    // App (is_agent=false) can create >500 and update `status` directly.
    let (st, app_big) = call(
        &router,
        "POST",
        "/v1/expenses?id=ex-big-app",
        Some(app_tok),
        Some(json!({ "merchant": "Laptop", "amount": 1200, "status": "draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{app_big}");
    let (st, app_status) = call(
        &router,
        "PATCH",
        "/v1/expenses/ex-big-app",
        Some(app_tok),
        Some(json!({ "status": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{app_status}");

    // Agent (is_agent=true) can create <=500 and update `note`, but >500, `status` changes, and deletes stage 202 Operations.
    let (st, agent_small) = call(
        &router,
        "POST",
        "/v1/expenses?id=ex-small-agent",
        Some(agent_tok),
        Some(json!({ "merchant": "Snack", "amount": 9, "status": "draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{agent_small}");

    let (st, agent_big) = call(
        &router,
        "POST",
        "/v1/expenses?id=ex-big-agent",
        Some(agent_tok),
        Some(json!({ "merchant": "TV", "amount": 900, "status": "draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{agent_big}");
    assert_eq!(agent_big["done"], false);

    let (st, agent_note) = call(
        &router,
        "PATCH",
        "/v1/expenses/ex-small-agent",
        Some(agent_tok),
        Some(json!({ "note": "categorized by agent" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{agent_note}");

    let (st, agent_status) = call(
        &router,
        "PATCH",
        "/v1/expenses/ex-small-agent",
        Some(agent_tok),
        Some(json!({ "status": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{agent_status}");
    assert_eq!(agent_status["done"], false);

    let (st, agent_del) = call(
        &router,
        "DELETE",
        "/v1/expenses/ex-small-agent",
        Some(agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{agent_del}");
    assert_eq!(agent_del["done"], false);

    // 8. MCP channel ALWAYS forces `actor.is_agent == true`, even when called with an Admin token,
    // returning an AEP-151 Operation JSON (not an error) when gated by `require_proposal`.
    let (st, mcp_big) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "create_record",
                "arguments": {
                    "collection": "expenses",
                    "body": { "merchant": "Couch", "amount": 1500, "status": "draft" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_big}");
    assert_eq!(mcp_big["result"]["isError"], false, "{mcp_big}");
    let mcp_op: Value = serde_json::from_str(
        mcp_big["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(mcp_op["done"], false, "MCP must gate with is_agent=true: {mcp_op}");
    assert!(mcp_op["path"].as_str().unwrap().starts_with("operations/"));

    // Direct human admin REST create >500 succeeds (is_direct_admin bypasses require_proposal).
    let (st, admin_big) = call(
        &router,
        "POST",
        "/v1/expenses?id=ex-big-admin",
        Some(&admin),
        Some(json!({ "merchant": "Couch", "amount": 1500, "status": "draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{admin_big}");

    // 9. Clearing policy via `PATCH /v1/types/expenses` with `policy: null` lifts the agent delete gate.
    let (st, cleared) = call(
        &router,
        "PATCH",
        "/v1/types/expenses",
        Some(&admin),
        Some(json!({ "policy": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cleared}");
    assert!(cleared.get("policy").is_none() || cleared["policy"].is_null());

    let (st, agent_del_ok) = call(
        &router,
        "DELETE",
        "/v1/expenses/ex-small-agent",
        Some(agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{agent_del_ok}");
}

#[tokio::test]
async fn aep_operations_proposals_lifecycle_records_links_schemas_blobs_and_mcp() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-lro-123".into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_server::router(hub);

    // 1. Setup admin & initial collection
    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-lro-123",
            "homestead_name": "LRO Homestead",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "tasks",
            "type_name": "task",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "done", "kind": "bool" }
            ],
            "policy": {
                "delete": { "require_proposal": "actor.is_agent" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Create two agents: agent-a (tasks:propose, schema:propose, blobs:propose) and agent-b (tasks:write).
    let mut toks = std::collections::HashMap::new();
    for (id, scopes) in [
        ("agent-a", json!(["tasks:propose", "schema:propose", "blobs:propose"])),
        ("agent-b", json!(["tasks:write"])),
    ] {
        let (st, _) = call(
            &router,
            "POST",
            &format!("/v1/apps?id={id}"),
            Some(&admin),
            Some(json!({ "display_name": id, "scopes": scopes, "client_kind": "agent" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let (st, t) = call(
            &router,
            "POST",
            &format!("/v1/apps/{id}:issueToken"),
            Some(&admin),
            Some(json!({})),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        toks.insert(id, t["token"].as_str().unwrap().to_string());
    }
    let agent_a = &toks["agent-a"];
    let agent_b = &toks["agent-b"];

    // Record initial `/v1/changes` cursor for agent-a so we verify operation completion events later.
    let (st, init_feed) = call(&router, "GET", "/v1/changes", Some(agent_a), None).await;
    assert_eq!(st, StatusCode::OK, "{init_feed}");
    let cursor0 = init_feed["next_cursor"].as_str().unwrap().to_string();

    // 2. Agent-A submits a multi-op proposal (`POST /v1/proposals`) with `$ref:0` link creation!
    let (st, batch_op) = call(
        &router,
        "POST",
        "/v1/proposals",
        Some(agent_a),
        Some(json!({
            "title": "Plan groceries",
            "reason": "From weekly meal plan",
            "derived_from": ["superusers/alex"],
            "changes": [
                { "op": "record_create", "collection": "tasks", "id": "tk-parent", "body": { "title": "Weekly shop", "done": false } },
                { "op": "record_create", "collection": "tasks", "id": "tk-child", "body": { "title": "Buy milk", "done": false } },
                { "op": "link_create", "from_path": "$ref:1", "relation": "part_of", "to_path": "$ref:0" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{batch_op}");
    let op_id = batch_op["id"].as_str().unwrap().to_string();
    let prop_path = batch_op["metadata"]["proposal"].as_str().unwrap().to_string();
    let prop_id = prop_path.strip_prefix("proposals/").unwrap().to_string();

    // `/v1/homestead/stats` reflects real pending proposals count!
    let (st, stats) = call(&router, "GET", "/v1/homestead/stats", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{stats}");
    assert_eq!(stats["open_proposals"], 1);

    // Agent-B cannot view Agent-A's operation or proposal (404).
    let (st, _) = call(&router, "GET", &format!("/v1/operations/{op_id}"), Some(agent_b), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&router, "GET", &format!("/v1/proposals/{prop_id}"), Some(agent_b), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Agent-A cannot approve its own proposal (403).
    let (st, self_app) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(agent_a),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{self_app}");

    // Admin approves the batch proposal.
    let (st, approved) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin),
        Some(json!({ "note": "Approved!" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["proposal"]["status"], "approved");
    assert_eq!(approved["operation"]["done"], true);

    // Agent-A polls the operation and also sees the completion event in `/v1/changes`!
    let (st, polled_op) = call(&router, "GET", &format!("/v1/operations/{op_id}"), Some(agent_a), None).await;
    assert_eq!(st, StatusCode::OK, "{polled_op}");
    assert_eq!(polled_op["done"], true);
    assert_eq!(polled_op["response"]["results"].as_array().unwrap().len(), 3);

    let (st, feed) = call(
        &router,
        "GET",
        &format!("/v1/changes?since={cursor0}"),
        Some(agent_a),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{feed}");
    assert!(
        feed["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == format!("operations/{op_id}") && e["record"]["done"] == true),
        "expected operation completion event in /v1/changes: {feed}"
    );

    // Verify link was created via `$ref:0` and 1-click Undo reverts agent-a's approved records!
    let (st, links) = call(&router, "GET", "/v1/links?path=tasks/tk-child", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{links}");
    assert_eq!(links["results"].as_array().unwrap().len(), 1);
    assert_eq!(links["results"][0]["to_path"], "tasks/tk-parent");

    let (st, undo) = call(
        &router,
        "POST",
        "/v1/apps/agent-a:undoChanges",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undo}");
    assert_eq!(undo["deleted"], 2);

    // 3. Schema proposal (`schema:propose`) & Blob delete proposal (`blobs:propose`) return 202 and apply on approve!
    let (st, schema_op) = call(
        &router,
        "POST",
        "/v1/types",
        Some(agent_a),
        Some(json!({
            "name": "bookmarks",
            "type_name": "bookmark",
            "fields": [{ "name": "url", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{schema_op}");
    let schema_prop = schema_op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap();
    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{schema_prop}:approve"),
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, bm_type) = call(&router, "GET", "/v1/types/bookmarks", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{bm_type}");

    // Upload a blob as admin, then agent-a (blobs:propose) tries DELETE /v1/blobs/{id} -> 202 -> reject -> blob stays!
    let upload_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "text/plain")
        .body(Body::from("hello world"))
        .unwrap();
    let upload_res = router.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_res.status(), StatusCode::OK);
    let blob_json: Value = serde_json::from_slice(
        &upload_res.into_body().collect().await.unwrap().to_bytes(),
    )
    .unwrap();
    let blob_id = blob_json["id"].as_str().unwrap();

    let (st, blob_op) = call(
        &router,
        "DELETE",
        &format!("/v1/blobs/{blob_id}"),
        Some(agent_a),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{blob_op}");
    let blob_op_id = blob_op["id"].as_str().unwrap();
    let blob_prop_id = blob_op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap();
    let (st, rej) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{blob_prop_id}:reject"),
        Some(&admin),
        Some(json!({ "reason": "Keep this file" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rej}");
    let (st, done_blob_op) = call(
        &router,
        "GET",
        &format!("/v1/operations/{blob_op_id}"),
        Some(agent_a),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done_blob_op["done"], true);
    assert_eq!(done_blob_op["error"]["status"], 403);
    // Blob still exists!
    let (st, _) = call(&router, "GET", &format!("/v1/blobs/{blob_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);

    // 4. MCP `propose_changes`, `list_operations`, `get_operation`, and `cancel_operation`!
    let (st, mcp_prop) = call(
        &router,
        "POST",
        "/mcp",
        Some(agent_a),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "propose_changes",
                "arguments": {
                    "title": "MCP staged task",
                    "changes": [
                        { "op": "record_create", "collection": "tasks", "body": { "title": "From MCP" } }
                    ]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_prop}");
    assert_eq!(mcp_prop["result"]["isError"], false, "{mcp_prop}");
    let mcp_op: Value = serde_json::from_str(
        mcp_prop["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    let mcp_op_path = mcp_op["path"].as_str().unwrap().to_string();
    assert_eq!(mcp_op["done"], false);

    let (st, mcp_cancel) = call(
        &router,
        "POST",
        "/mcp",
        Some(agent_a),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "cancel_operation",
                "arguments": { "path": mcp_op_path }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_cancel}");
    assert_eq!(mcp_cancel["result"]["isError"], false, "{mcp_cancel}");
    let cancelled_op: Value = serde_json::from_str(
        mcp_cancel["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(cancelled_op["done"], true);
    assert_eq!(cancelled_op["error"]["status"], 499);

    // 5. OpenAPI documents Operation, Proposal, 202 Accepted, /v1/operations, /v1/proposals.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["components"]["schemas"].get("Operation").is_some());
    assert!(spec["components"]["schemas"].get("Proposal").is_some());
    assert!(spec["paths"].get("/v1/operations").is_some());
    assert!(spec["paths"].get("/v1/proposals").is_some());
    assert!(spec["paths"]["/v1/tasks"]["post"]["responses"].get("202").is_some());
}

#[tokio::test]
async fn homestead_permissions_v2_groups_grants_field_policies_attenuation_and_explain() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-v2-perms".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    // Setup admin (superusers/alex) and member (users/sam).
    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-v2-perms",
            "homestead_name": "Perms V2 Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();
    let admin_principal = setup["superuser"]["path"].as_str().unwrap().to_string();

    let (st, sam_rec) = call(
        &router,
        "POST",
        "/v1/users?id=sam",
        Some(&admin),
        Some(json!({ "display_name": "Sam" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sam_rec}");
    let sam = hub.store.start_session("users/sam", None).unwrap().token;

    // 1. Groups CRUD, nesting, cycle rejection, and manager authority.
    let (st, grp_design) = call(
        &router,
        "POST",
        "/v1/groups",
        Some(&admin),
        Some(json!({ "id": "design", "display_name": "Design" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{grp_design}");
    assert_eq!(grp_design["path"], "groups/design");

    let (st, grp_team) = call(
        &router,
        "POST",
        "/v1/groups",
        Some(&admin),
        Some(json!({ "id": "team", "display_name": "Team" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{grp_team}");

    // Nest groups/design inside groups/team, and make users/sam a manager of groups/design.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/groups/team/members",
        Some(&admin),
        Some(json!({ "member": "groups/design" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/groups/design/members",
        Some(&admin),
        Some(json!({ "member": "users/sam", "role": "manager" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Cycle rejection: groups/design cannot contain groups/team!
    let (st, cyc) = call(
        &router,
        "POST",
        "/v1/groups/design/members",
        Some(&admin),
        Some(json!({ "member": "groups/team" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{cyc}");

    // Group manager (Sam) can update groups/design description without being Admin!
    let (st, upd_grp) = call(
        &router,
        "PATCH",
        "/v1/groups/design",
        Some(&sam),
        Some(json!({ "description": "Product & brand design" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd_grp}");
    assert_eq!(upd_grp["description"], "Product & brand design");

    // 2. Register collections with `default_posture`, reference traversal, `next.*`, `deny`, and `fields`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "projects",
            "id_prefix": "pr",
            "fields": [
                { "name": "title", "kind": "string", "required": true }
            ],
            "policy": {
                "default_posture": "owner_and_grants"
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "vault_notes",
            "id_prefix": "vn",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "secret_pin", "kind": "string", "required": false },
                { "name": "approved", "kind": "bool", "required": false },
                { "name": "project", "kind": "reference", "collection": "projects", "required": false }
            ],
            "policy": {
                "default_posture": "owner_and_grants",
                "read": {
                    "allow": "is_owner(actor, record) || has_grant(actor, record, \"read\") || is_owner(actor, record.project)",
                    "deny": "actor.is_agent && record.title == \"Top Secret\""
                },
                "update": {
                    "allow": "(is_owner(actor, record) || has_grant(actor, record, \"update\")) && next.owner == record.owner"
                },
                "fields": {
                    "secret_pin": {
                        "read": "in_group(actor, \"groups/admins\")",
                        "write": "in_group(actor, \"groups/admins\")"
                    },
                    "approved": {
                        "require_proposal": "actor.is_agent"
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Under strict `owner_and_grants`, a regular user (`users/pat`) who is NOT in `groups/team`
    // cannot create a `groups/team`-owned project, whereas Sam (in `groups/design` ⊂ `groups/team`) CAN!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/users?id=pat",
        Some(&admin),
        Some(json!({ "display_name": "Pat" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pat = hub.store.start_session("users/pat", None).unwrap().token;

    let (st, pat_denied_proj) = call(
        &router,
        "POST",
        "/v1/projects?id=pr-1",
        Some(&pat),
        Some(json!({ "title": "Website Launch", "owner": "groups/team" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{pat_denied_proj}");

    let (st, proj) = call(
        &router,
        "POST",
        "/v1/projects?id=pr-1",
        Some(&sam),
        Some(json!({ "title": "Website Launch", "owner": "groups/team" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{proj}");

    // Create Alex's private note linked to `projects/pr-1` and another completely private note.
    let (st, vn1) = call(
        &router,
        "POST",
        "/v1/vault_notes?id=vn-1",
        Some(&admin),
        Some(json!({
            "title": "Design Spec",
            "secret_pin": "9942-ALPHA",
            "approved": false,
            "project": "projects/pr-1",
            "owner": admin_principal
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{vn1}");

    let (st, vn2) = call(
        &router,
        "POST",
        "/v1/vault_notes?id=vn-2",
        Some(&admin),
        Some(json!({
            "title": "Private Diary",
            "secret_pin": "7777-BETA",
            "owner": admin_principal
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{vn2}");

    // 3. Reference traversal + Field read redaction + `?filter=` and `/v1/search` side-channel protection!
    // Sam can read `vn-1` via `is_owner(actor, record.project)` (transitive `groups/design ⊂ groups/team`),
    // CANNOT see `vn-2`, and `secret_pin` is redacted on `vn-1`!
    let (st, sam_vn1) = call(&router, "GET", "/v1/vault_notes/vn-1", Some(&sam), None).await;
    assert_eq!(st, StatusCode::OK, "{sam_vn1}");
    assert_eq!(sam_vn1["title"], "Design Spec");
    assert!(
        sam_vn1.get("secret_pin").is_none(),
        "secret_pin must be redacted for non-admin: {sam_vn1}"
    );
    let (st, _) = call(&router, "GET", "/v1/vault_notes/vn-2", Some(&sam), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Side-channel guard: Sam filtering on redacted field `secret_pin` is rejected with 403!
    let (st, filt_err) = call(
        &router,
        "GET",
        "/v1/vault_notes?filter=secret_pin%20%3D%3D%20%229942-ALPHA%22",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{filt_err}");

    // Global search for hidden field value returns 0 hits for Sam, 1 hit for Alex!
    let (st, sam_search) = call(&router, "GET", "/v1/search?q=9942", Some(&sam), None).await;
    assert_eq!(st, StatusCode::OK, "{sam_search}");
    assert_eq!(sam_search["results"].as_array().unwrap().len(), 0);

    let (st, alex_search) = call(&router, "GET", "/v1/search?q=9942", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{alex_search}");
    assert_eq!(alex_search["results"].as_array().unwrap().len(), 1);

    // `/v1/changes` also redacts `secret_pin` for Sam!
    let (st, sam_changes) = call(&router, "GET", "/v1/changes?since=0", Some(&sam), None).await;
    assert_eq!(st, StatusCode::OK, "{sam_changes}");
    let vn1_change = sam_changes["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["path"] == "vault_notes/vn-1")
        .expect("vn-1 change visible to sam");
    assert!(vn1_change["record"].get("secret_pin").is_none());

    // 4. Per-record Grants (`allow` with `fields` mask, `next.owner` guard, field `write` deny, and "Hide from AI" `deny` grant).
    let (st, grant_sam) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "users/sam",
            "resource": "vault_notes/vn-2",
            "verbs": ["read", "update"],
            "effect": "allow",
            "fields": ["title"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{grant_sam}");
    let grant_id = grant_sam["id"].as_str().unwrap().to_string();

    // Now Sam CAN read `vn-2` (only `title` + envelope) and update `title`!
    let (st, sam_vn2) = call(&router, "GET", "/v1/vault_notes/vn-2", Some(&sam), None).await;
    assert_eq!(st, StatusCode::OK, "{sam_vn2}");
    assert_eq!(sam_vn2["title"], "Private Diary");
    assert!(sam_vn2.get("secret_pin").is_none());

    // Record grants convenience endpoint works!
    let (st, rec_grants) = call(
        &router,
        "GET",
        "/v1/vault_notes/vn-2/grants",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rec_grants}");
    assert_eq!(rec_grants["results"].as_array().unwrap().len(), 1);

    // `next.owner == record.owner` blocks Sam from stealing ownership of `vn-2`!
    let (st, steal) = call(
        &router,
        "PATCH",
        "/v1/vault_notes/vn-2",
        Some(&sam),
        Some(json!({ "owner": "users/sam" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{steal}");

    // Field `write` policy blocks Sam from writing `secret_pin`!
    let (st, pin_edit) = call(
        &router,
        "PATCH",
        "/v1/vault_notes/vn-2",
        Some(&sam),
        Some(json!({ "secret_pin": "0000" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{pin_edit}");

    // Updating `title` succeeds!
    let (st, ok_edit) = call(
        &router,
        "PATCH",
        "/v1/vault_notes/vn-2",
        Some(&sam),
        Some(json!({ "title": "Shared Diary" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_edit}");
    assert_eq!(ok_edit["title"], "Shared Diary");

    // Revoke grant -> Sam loses access to `vn-2` immediately!
    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/v1/grants/{grant_id}"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/vault_notes/vn-2", Some(&sam), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 5. Agent + "Hide from AI assistants" `deny` grant + Field `require_proposal` + Anti-escalation!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=ai-helper",
        Some(&admin),
        Some(json!({
            "display_name": "AI Helper",
            "client_kind": "agent",
            "scopes": ["vault_notes:write", "projects:read", "grants:manage"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, agent_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/ai-helper:issueToken",
        Some(&admin),
        Some(json!({ "ttl_seconds": 3600 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{agent_tok_res}");
    let agent_tok = agent_tok_res["token"].as_str().unwrap().to_string();
    assert!(agent_tok_res["expire_time"].is_string());

    // Create a group-owned note (groups/team, which contains Sam via groups/design and let's add agent too)
    // so both Sam and agent can access it, then test field `require_proposal` and "Hide from AI assistants".
    let (st, _) = call(
        &router,
        "POST",
        "/v1/groups/team/members",
        Some(&admin),
        Some(json!({ "member": "apps/ai-helper" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, vn3) = call(
        &router,
        "POST",
        "/v1/vault_notes?id=vn-3",
        Some(&admin),
        Some(json!({ "title": "Team Note", "owner": "groups/team" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{vn3}");

    let (st, prop_field) = call(
        &router,
        "PATCH",
        "/v1/vault_notes/vn-3",
        Some(&agent_tok),
        Some(json!({ "approved": true })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{prop_field}");
    assert_eq!(prop_field["done"], false);

    // "Hide from AI assistants" deny grant overrides `groups/household` ownership for agents!
    let (st, hide_grant) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "*",
            "resource": "vault_notes/vn-3",
            "verbs": ["*"],
            "effect": "deny",
            "condition": "actor.is_agent"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{hide_grant}");

    let (st, _) = call(&router, "GET", "/v1/vault_notes/vn-3", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "agent must be blocked by deny grant");
    let (st, _) = call(&router, "GET", "/v1/vault_notes/vn-3", Some(&sam), None).await;
    assert_eq!(st, StatusCode::OK, "human member still sees household note");

    // Anti-escalation: agent with only `projects:read` + `grants:manage` CANNOT grant `projects:update`!
    let (st, esc) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&agent_tok),
        Some(json!({
            "subject": "users/sam",
            "resource": "projects/pr-1",
            "verbs": ["update"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{esc}");

    // 6. Token Attenuation (`POST /v1/tokens:attenuate`) with strict monotonic narrowing + `cel_constraint`!
    let (st, att_res) = call(
        &router,
        "POST",
        "/v1/tokens:attenuate",
        Some(&admin),
        Some(json!({
            "scopes": ["vault_notes:read"],
            "ttl_seconds": 600,
            "cel_constraint": "record.title == \"Design Spec\""
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{att_res}");
    let att_tok = att_res["token"].as_str().unwrap().to_string();

    // Attenuated token can read `vn-1` ("Design Spec"), CANNOT read `vn-2` ("Shared Diary"), and CANNOT write!
    let (st, att_ok) = call(&router, "GET", "/v1/vault_notes/vn-1", Some(&att_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{att_ok}");
    let (st, _) = call(&router, "GET", "/v1/vault_notes/vn-2", Some(&att_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, att_write) = call(
        &router,
        "PATCH",
        "/v1/vault_notes/vn-1",
        Some(&att_tok),
        Some(json!({ "title": "Nope" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{att_write}");

    // Cannot widen attenuated token back to `vault_notes:write`!
    let (st, widen) = call(
        &router,
        "POST",
        "/v1/tokens:attenuate",
        Some(&att_tok),
        Some(json!({ "scopes": ["vault_notes:write"] })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{widen}");

    // 7. Dry-run Policy Simulator (`POST /v1/policies:explain`)!
    let (st, exp_sam) = call(
        &router,
        "POST",
        "/v1/policies:explain",
        Some(&admin),
        Some(json!({
            "actor": "users/sam",
            "verb": "read",
            "resource": "vault_notes/vn-1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exp_sam}");
    assert_eq!(exp_sam["decision"], "allow");
    assert_eq!(exp_sam["redacted_fields"], json!(["secret_pin"]));
    assert!(!exp_sam["trace"].as_array().unwrap().is_empty());

    let (st, exp_agent) = call(
        &router,
        "POST",
        "/v1/policies:explain",
        Some(&admin),
        Some(json!({
            "actor": "apps/ai-helper",
            "verb": "read",
            "resource": "vault_notes/vn-3"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exp_agent}");
    assert_eq!(exp_agent["decision"], "deny", "{exp_agent}");
    assert!(exp_agent["reason"].is_string(), "{exp_agent}");

    // 8. OpenAPI 3.1 documents all PR 2 endpoints and schemas.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    for schema_name in ["Group", "GroupMember", "Grant", "FieldPolicy", "PolicyExplainResult"] {
        assert!(
            spec["components"]["schemas"].get(schema_name).is_some(),
            "missing OpenAPI schema {schema_name}"
        );
    }
    for path in ["/v1/groups", "/v1/grants", "/v1/tokens:attenuate", "/v1/policies:explain"] {
        assert!(spec["paths"].get(path).is_some(), "missing OpenAPI path {path}");
    }

    // 9. MCP tools: list_groups, create_grant, list_grants, revoke_grant, explain_policy + people preset redaction!
    let (st, mcp_groups) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": { "name": "list_groups", "arguments": {} }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_groups}");
    assert_eq!(mcp_groups["result"]["isError"], false, "{mcp_groups}");
    let grp_val: Value =
        serde_json::from_str(mcp_groups["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(grp_val["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["id"] == "admins"));

    let (st, mcp_exp) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": {
                "name": "explain_policy",
                "arguments": {
                    "actor": "users/sam",
                    "verb": "read",
                    "resource": "vault_notes/vn-1"
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_exp}");
    assert_eq!(mcp_exp["result"]["isError"], false, "{mcp_exp}");
    let exp_val: Value =
        serde_json::from_str(mcp_exp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(exp_val["decision"], "allow");
    assert_eq!(exp_val["redacted_fields"], json!(["secret_pin"]));

    // Grant Pat CPA (in groups/guests) read access to users/alex with field mask ["display_name"] via MCP `create_grant`, verify redaction, then revoke via MCP `revoke_grant`!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/users?id=alex",
        Some(&admin),
        Some(json!({ "display_name": "Alex", "email": "alex@home.test" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/users?id=cpa",
        Some(&admin),
        Some(json!({ "display_name": "Pat CPA" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cpa = hub.store.start_session("users/cpa", None).unwrap().token;

    let (st, mcp_grant) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "tools/call",
            "params": {
                "name": "create_grant",
                "arguments": {
                    "subject": "users/cpa",
                    "resource": "users/alex",
                    "verbs": ["read"],
                    "fields": ["display_name"],
                    "effect": "allow"
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_grant}");
    assert_eq!(mcp_grant["result"]["isError"], false, "{mcp_grant}");
    let gr_val: Value =
        serde_json::from_str(mcp_grant["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let gr_path = gr_val["path"].as_str().unwrap().to_string();

    let (st, cpa_view) = call(&router, "GET", "/v1/users/alex", Some(&cpa), None).await;
    assert_eq!(st, StatusCode::OK, "{cpa_view}");
    assert_eq!(cpa_view["display_name"], "Alex");
    assert!(cpa_view.get("email").is_none());

    let (st, mcp_revoke) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 104,
            "method": "tools/call",
            "params": {
                "name": "revoke_grant",
                "arguments": { "path": gr_path }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_revoke}");
    assert_eq!(mcp_revoke["result"]["isError"], false, "{mcp_revoke}");
}

async fn next_sse_frame(body: &mut axum::body::Body) -> Option<(String, String, Value)> {
    let mut buf = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if let Some(pos) = buf.find("\n\n") {
            let block = buf[..pos].to_string();
            let mut ev_name = String::new();
            let mut ev_id = String::new();
            let mut data_lines = Vec::new();
            for line in block.lines() {
                if let Some(v) = line.strip_prefix("event:") {
                    ev_name = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("id:") {
                    ev_id = v.trim().to_string();
                } else if let Some(v) = line.strip_prefix("data:") {
                    data_lines.push(v.trim());
                }
            }
            if !data_lines.is_empty() {
                let raw = data_lines.join("\n");
                let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
                return Some((ev_name, ev_id, parsed));
            }
            buf.drain(..pos + 2);
            continue;
        }
        let next = tokio::time::timeout_at(deadline, body.frame()).await.ok()?;
        match next {
            Some(Ok(frame)) => {
                if let Ok(bytes) = frame.into_data() {
                    buf.push_str(&String::from_utf8_lossy(&bytes));
                }
            }
            _ => return None,
        }
    }
}

#[tokio::test]
async fn homestead_realtime_sse_changes_stream_filters_redacts_resumes_and_revokes() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-sse".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-sse",
            "homestead_name": "Realtime Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/users?id=sam",
        Some(&admin),
        Some(json!({ "display_name": "Sam" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sam = hub.store.start_session("users/sam", None).unwrap().token;

    // Register a collection with field-level redaction on `secret_pin`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "tasks",
            "id_prefix": "tk",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "done", "kind": "bool", "required": false },
                { "name": "secret_pin", "kind": "string", "required": false }
            ],
            "policy": {
                "fields": {
                    "secret_pin": {
                        "read": "in_group(actor, \"groups/admins\")"
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Side-channel guard: Sam cannot open an SSE stream filtering on redacted `secret_pin` (403).
    let (st, err_body) = call(
        &router,
        "GET",
        "/v1/changes:stream?collections=tasks&filter=secret_pin%20%3D%3D%20%229942%22",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_body}");

    // 2. Open SSE stream for Sam with `?collections=tasks&filter=done == false` (tailing from now).
    let req = Request::builder()
        .method("GET")
        .uri("/v1/changes:stream?collections=tasks&filter=done%20%3D%3D%20false")
        .header("authorization", format!("Bearer {sam}"))
        .body(Body::empty())
        .unwrap();
    let resp = router.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("text/event-stream"));
    let mut sse_body = resp.into_body();

    // Immediate `ready` frame with current cursor.
    let (ev, ready_id, ready_data) = next_sse_frame(&mut sse_body).await.expect("ready frame");
    assert_eq!(ev, "ready");
    assert!(!ready_id.is_empty());
    assert_eq!(ready_data["cursor"], ready_id);

    // 3. Create a matching record -> immediate `upsert` with `secret_pin` redacted for Sam!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-1",
        Some(&admin),
        Some(json!({ "title": "Buy milk", "done": false, "secret_pin": "9942" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, seq1, data1) = next_sse_frame(&mut sse_body).await.expect("upsert frame");
    assert_eq!(ev, "upsert");
    assert_eq!(data1["path"], "tasks/tk-1");
    assert_eq!(data1["record"]["title"], "Buy milk");
    assert!(
        data1["record"].get("secret_pin").is_none(),
        "secret_pin must be redacted on SSE stream: {data1}"
    );

    // 4. Update record to `done: true` -> no longer matches `done == false`, so SSE emits `remove`!
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/tasks/tk-1",
        Some(&admin),
        Some(json!({ "done": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, seq2, data2) = next_sse_frame(&mut sse_body).await.expect("remove frame");
    assert_eq!(ev, "remove");
    assert_eq!(data2["path"], "tasks/tk-1");
    assert!(data2.get("record").is_none());
    assert!(seq2.parse::<i64>().unwrap() > seq1.parse::<i64>().unwrap());

    // 5. Revoke Sam's token -> next write wakes stream and closes it with `error` (401)!
    hub.store.revoke_token(&sam).unwrap();
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-2",
        Some(&admin),
        Some(json!({ "title": "After revoke", "done": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, _, err_ev) = next_sse_frame(&mut sse_body).await.expect("revoked error frame");
    assert_eq!(ev, "error");
    assert_eq!(err_ev["status"], 401);
    drop(sse_body);

    // 6. `Last-Event-ID` resume replays missed `tasks/tk-2` cleanly for Alex (with `secret_pin` visible to admin!).
    let resume_req = Request::builder()
        .method("GET")
        .uri("/v1/changes:stream?collections=tasks")
        .header("authorization", format!("Bearer {admin}"))
        .header("last-event-id", &seq2)
        .body(Body::empty())
        .unwrap();
    let resume_resp = router.clone().oneshot(resume_req).await.unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);
    let mut resume_body = resume_resp.into_body();
    let (ev, _, _) = next_sse_frame(&mut resume_body).await.expect("resume ready");
    assert_eq!(ev, "ready");
    let (ev, _, missed) = next_sse_frame(&mut resume_body).await.expect("replayed tk-2");
    assert_eq!(ev, "upsert");
    assert_eq!(missed["path"], "tasks/tk-2");
    assert_eq!(missed["record"]["title"], "After revoke");

    // 7. OpenAPI 3.1 documents `/v1/changes:stream`.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["paths"].get("/v1/changes:stream").is_some());
}

struct SseReader {
    body: axum::body::Body,
    buf: String,
}

impl SseReader {
    fn new(body: axum::body::Body) -> Self {
        Self {
            body,
            buf: String::new(),
        }
    }

    async fn next_frame(&mut self, timeout_ms: u64) -> Option<(String, String, Value)> {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            if let Some(pos) = self.buf.find("\n\n") {
                let block = self.buf[..pos].to_string();
                self.buf.drain(..pos + 2);
                let mut ev_name = String::new();
                let mut ev_id = String::new();
                let mut data_lines = Vec::new();
                for line in block.lines() {
                    if let Some(v) = line.strip_prefix("event:") {
                        ev_name = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("id:") {
                        ev_id = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("data:") {
                        data_lines.push(v.trim());
                    }
                }
                if !data_lines.is_empty() {
                    let raw = data_lines.join("\n");
                    let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
                    return Some((ev_name, ev_id, parsed));
                }
                continue;
            }
            let next = tokio::time::timeout_at(deadline, self.body.frame())
                .await
                .ok()?;
            match next {
                Some(Ok(frame)) => {
                    if let Ok(bytes) = frame.into_data() {
                        self.buf.push_str(&String::from_utf8_lossy(&bytes));
                    }
                }
                _ => return None,
            }
        }
    }
}

async fn mcp_post_with_session(
    router: &axum::Router,
    token: &str,
    session_id: Option<&str>,
    body: Value,
) -> (StatusCode, Option<String>, Value) {
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(sid) = session_id {
        b = b.header("mcp-session-id", sid);
    }
    let req = b.body(Body::from(body.to_string())).unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let out_sid = res
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, out_sid, json)
}

#[tokio::test]
async fn homestead_mcp_streamable_http_sse_sessions_subscriptions_proposals_and_security() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-mcp-sse".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-mcp-sse",
            "homestead_name": "MCP SSE Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/users?id=sam",
        Some(&admin),
        Some(json!({ "display_name": "Sam" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sam = hub.store.start_session("users/sam", None).unwrap().token;

    // Collection `tasks` with:
    // - field `human_note` hidden from AI agents (`!actor.is_agent`)
    // - `delete` requiring a proposal whenever `actor.is_agent` is true
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "tasks",
            "id_prefix": "tk",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "human_note", "kind": "string", "required": false }
            ],
            "policy": {
                "delete": { "require_proposal": "actor.is_agent" },
                "fields": {
                    "human_note": { "read": "!actor.is_agent" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Unauthenticated GET /mcp -> 401 RFC 9728 OAuth challenge; wrong Accept -> 406.
    let unauth_resp = router
        .clone()
        .oneshot(Request::builder().method("GET").uri("/mcp").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);
    assert!(unauth_resp.headers().contains_key("www-authenticate"));

    let bad_accept = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("authorization", format!("Bearer {admin}"))
                .header("accept", "application/json")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_accept.status(), StatusCode::NOT_ACCEPTABLE);

    // 2. Initialize returns `Mcp-Session-Id` and advertises `resources.subscribe` + `listChanged`.
    let (st, sid_opt, init) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{init}");
    let sid = sid_opt.expect("Mcp-Session-Id returned on initialize");
    assert!(sid.starts_with("mcps_"));
    assert_eq!(init["result"]["capabilities"]["resources"]["subscribe"], true);
    assert_eq!(init["result"]["capabilities"]["resources"]["listChanged"], true);

    // Stateless POST /mcp without Mcp-Session-Id still works for existing clients.
    let (st, _, ping) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({"jsonrpc": "2.0", "id": 2, "method": "ping", "params": {}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ping["result"].is_object());

    // Another principal (Sam) cannot hijack Alex's Mcp-Session-Id (404).
    let (st, _, _) = mcp_post_with_session(
        &router,
        &sam,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 3, "method": "ping", "params": {}}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Dynamic resources: templates, list, and agent-redacted `resources/read`.
    let (st, _, tmpl) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 4, "method": "resources/templates/list", "params": {}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let templates = tmpl["result"]["resourceTemplates"].as_array().unwrap();
    assert_eq!(templates.len(), 3);

    let (st, _, rlist) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list", "params": {}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let uris: Vec<&str> = rlist["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(uris.contains(&"homestead://collections/tasks"));
    assert!(
        !uris.iter().any(|u| u.starts_with("homestead://docs/")),
        "Homestead BaaS should not advertise removed app-platform docs: {uris:?}"
    );

    // Create task with `human_note` and verify MCP `resources/read` redacts it (`is_agent = true`!).
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-1",
        Some(&admin),
        Some(json!({ "title": "Pay rent", "human_note": "PIN 4321" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, rread) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 6, "method": "resources/read", "params": {"uri": "homestead://records/tasks/tk-1"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rread}");
    let rec_json: Value =
        serde_json::from_str(rread["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(rec_json["title"], "Pay rent");
    assert!(
        rec_json.get("human_note").is_none(),
        "human_note must be redacted on MCP resources/read: {rec_json}"
    );

    // 4. Open GET /mcp SSE stream bound to `sid` and subscribe to `tasks` collection & `tk-1`.
    let sse_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("authorization", format!("Bearer {admin}"))
                .header("accept", "text/event-stream")
                .header("mcp-session-id", &sid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_eq!(
        sse_resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok()),
        Some(sid.as_str())
    );
    let mut sse = SseReader::new(sse_resp.into_body());

    let (st, _, sub_res) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 7, "method": "resources/subscribe", "params": {"uri": "homestead://collections/tasks"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sub_res}");
    assert!(sub_res["result"].is_object());

    // Update `tasks/tk-1` -> SSE immediately emits `notifications/resources/updated` for `homestead://collections/tasks`!
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/tasks/tk-1",
        Some(&admin),
        Some(json!({ "title": "Pay rent today" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, seq1, msg1) = sse.next_frame(3000).await.expect("collection update notification");
    assert_eq!(ev, "message");
    assert!(!seq1.is_empty());
    assert_eq!(msg1["method"], "notifications/resources/updated");
    assert_eq!(msg1["params"]["uri"], "homestead://collections/tasks");
    assert_eq!(msg1["params"]["_meta"]["record"], "tasks/tk-1");

    // 5. Hide `tasks/tk-secret` from AI assistants (`deny read` when `actor.is_agent == true`):
    //    MCP SSE must NEVER push a notification for a hidden record, and `resources/read` returns error!
    let (st, grant_res) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "*",
            "resource": "tasks/tk-secret",
            "verbs": ["read"],
            "effect": "deny",
            "condition": "actor.is_agent == true"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{grant_res}");

    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-secret",
        Some(&admin),
        Some(json!({ "title": "Surprise party" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    assert!(
        sse.next_frame(250).await.is_none(),
        "agent-hidden record must not emit notification on GET /mcp"
    );

    let (st, _, hidden_read) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 8, "method": "resources/read", "params": {"uri": "homestead://records/tasks/tk-secret"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        hidden_read["error"].is_object(),
        "agent-hidden record must fail resources/read: {hidden_read}"
    );

    // 6. Unsubscribe from `homestead://collections/tasks` -> writes no longer trigger notifications.
    let (st, _, _) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 9, "method": "resources/unsubscribe", "params": {"uri": "homestead://collections/tasks"}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/tasks/tk-1",
        Some(&admin),
        Some(json!({ "title": "Quiet update" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        sse.next_frame(250).await.is_none(),
        "unsubscribed collection must not emit notifications"
    );

    // 7. Zero-polling Proposal / Operation auto-subscribe wakeup!
    //    `delete_record` triggers `RequireProposal` because `actor.is_agent == true` -> returns pending Operation.
    let (st, _, del_res) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "delete_record",
                "arguments": { "path": "tasks/tk-1" }
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{del_res}");
    assert_eq!(del_res["result"]["isError"], false, "{del_res}");
    let op_json: Value =
        serde_json::from_str(del_res["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(op_json["done"], false, "{op_json}");
    let op_id = op_json["id"].as_str().unwrap().to_string();
    let proposal_path = op_json["metadata"]["proposal"].as_str().unwrap().to_string();
    let expected_op_uri = format!("homestead://operations/{op_id}");

    // Human approves the proposal -> GET /mcp wakes up IMMEDIATELY with `notifications/resources/updated`!
    let (st, approved) = call(
        &router,
        "POST",
        &format!("/v1/{proposal_path}:approve"),
        Some(&admin),
        Some(json!({ "note": "Looks good" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");

    let (ev, op_seq, op_msg) = sse
        .next_frame(3000)
        .await
        .expect("auto-subscribed operation completion notification");
    assert_eq!(ev, "message");
    assert_eq!(op_msg["method"], "notifications/resources/updated");
    assert_eq!(op_msg["params"]["uri"], expected_op_uri);
    assert_eq!(op_msg["params"]["_meta"]["done"], true);

    // Agent can read the completed Operation via `resources/read`.
    let (st, _, op_read) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 11, "method": "resources/read", "params": {"uri": expected_op_uri}}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{op_read}");
    let op_snap: Value =
        serde_json::from_str(op_read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(op_snap["done"], true);

    // 8. Schema change immediately emits `notifications/resources/list_changed`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "notes",
            "id_prefix": "nt",
            "fields": [{ "name": "body", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, _, list_changed) = sse
        .next_frame(3000)
        .await
        .expect("resources/list_changed notification");
    assert_eq!(ev, "message");
    assert_eq!(list_changed["method"], "notifications/resources/list_changed");

    // 9. `Last-Event-ID` resumption replays missed operation completion cleanly.
    let resume_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("authorization", format!("Bearer {admin}"))
                .header("accept", "text/event-stream")
                .header("mcp-session-id", &sid)
                .header("last-event-id", seq1)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resume_resp.status(), StatusCode::OK);
    let mut resume_sse = SseReader::new(resume_resp.into_body());
    let (ev, replayed_seq, replayed) = resume_sse
        .next_frame(3000)
        .await
        .expect("replayed operation update");
    assert_eq!(ev, "message");
    assert_eq!(replayed_seq, op_seq);
    assert_eq!(replayed["params"]["uri"], expected_op_uri);
    drop(resume_sse);

    // 10. `DELETE /mcp` terminates the session and immediately closes the live SSE stream.
    let del_session = router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/mcp")
                .header("authorization", format!("Bearer {admin}"))
                .header("mcp-session-id", &sid)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_session.status(), StatusCode::NO_CONTENT);

    assert!(
        sse.next_frame(1000).await.is_none(),
        "GET /mcp stream should close immediately on DELETE /mcp"
    );

    // Subsequent POST /mcp with terminated session ID returns 404.
    let (st, _, _) = mcp_post_with_session(
        &router,
        &admin,
        Some(&sid),
        json!({"jsonrpc": "2.0", "id": 12, "method": "ping", "params": {}}),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 11. Sessionless GET /mcp + live token revocation: revoking Sam's token closes his stream cleanly.
    let sam_sse_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/mcp")
                .header("authorization", format!("Bearer {sam}"))
                .header("accept", "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sam_sse_resp.status(), StatusCode::OK);
    let mut sam_sse = SseReader::new(sam_sse_resp.into_body());

    // Schema change wakes Sam's sessionless stream with `notifications/resources/list_changed`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "bookmarks",
            "id_prefix": "bm",
            "fields": [{ "name": "url", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (ev, _, bm_changed) = sam_sse
        .next_frame(3000)
        .await
        .expect("sessionless list_changed");
    assert_eq!(ev, "message");
    assert_eq!(bm_changed["method"], "notifications/resources/list_changed");

    // Revoke Sam's token -> next schema change wakes Sam's stream and closes it cleanly without pushing!
    hub.store.revoke_token(&sam).unwrap();
    let (st, _) = call(
        &router,
        "DELETE",
        "/v1/types/bookmarks",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        sam_sse.next_frame(1000).await.is_none(),
        "revoked token must close GET /mcp without pushing post-revocation events"
    );
}

#[tokio::test]
async fn homestead_auth_v2_superusers_users_passwords_modes_impersonation_and_agent_guardrails() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("boot-code-42".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    // 1. Public config starts with no superuser and standalone Homestead default `signup_mode: "open"`.
    let (st, cfg) = call(&router, "GET", "/v1/auth/config", None, None).await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["has_superuser"], false);
    assert_eq!(cfg["signup_mode"], "open");

    // Wrong setup code rejected on bootstrap.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "wrong",
            "email": "ops@example.com",
            "password": "super-secret-password"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Valid first-run superuser bootstrap succeeds and returns operator token.
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "boot-code-42",
            "email": "Ops@Example.com",
            "password": "super-secret-password",
            "display_name": "Alex Ops"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let su_tok = boot["token"].as_str().unwrap().to_string();
    let su_id = boot["superuser"]["id"].as_str().unwrap().to_string();
    assert_eq!(boot["superuser"]["email"], "ops@example.com");

    // Second bootstrap is refused.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "boot-code-42",
            "email": "ops2@example.com",
            "password": "super-secret-password"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);

    // Superuser sign-in with email + password works; wrong password -> 401.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/superusers:signInWithPassword",
        None,
        Some(json!({ "email": "ops@example.com", "password": "wrong-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (st, su_signin) = call(
        &router,
        "POST",
        "/v1/superusers:signInWithPassword",
        None,
        Some(json!({ "email": "OPS@example.com", "password": "super-secret-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{su_signin}");
    assert_eq!(su_signin["superuser"]["id"], su_id);

    // Superuser cannot be deleted when it is the last one; adding a 2nd allows deleting the 2nd.
    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/v1/superusers/{su_id}"),
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);

    let (st, su2) = call(
        &router,
        "POST",
        "/v1/superusers",
        Some(&su_tok),
        Some(json!({ "email": "ops2@example.com", "password": "second-password-123" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{su2}");
    let su2_id = su2["id"].as_str().unwrap().to_string();
    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/v1/superusers/{su2_id}"),
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Standalone Homestead `/v1/types` exposes `users` (NO `people`) and allows extending `users`.
    let (st, types) = call(&router, "GET", "/v1/types", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{types}");
    let type_names: Vec<&str> = types["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(type_names.contains(&"users"), "{type_names:?}");
    assert!(!type_names.contains(&"people"), "Homestead should not list people: {type_names:?}");

    // Superusers are strictly isolated from `/v1/users`.
    let (st, users_empty) = call(&router, "GET", "/v1/users", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{users_empty}");
    assert_eq!(users_empty["results"].as_array().unwrap().len(), 0);

    // Extending `users` with a custom `bio` field succeeds; removing core `email` fails; deleting `users` fails.
    let mut extended_fields = types["results"][0]["fields"].as_array().unwrap().clone();
    extended_fields.push(json!({ "name": "bio", "kind": "string", "required": false }));
    let (st, upd_users) = call(
        &router,
        "PATCH",
        "/v1/types/users",
        Some(&su_tok),
        Some(json!({ "fields": extended_fields })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd_users}");

    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/types/users",
        Some(&su_tok),
        Some(json!({ "fields": [{ "name": "display_name", "kind": "string", "required": true }] })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call(&router, "DELETE", "/v1/types/users", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);

    // 3. Self-service `POST /v1/auth:signUp` in `open` mode.
    let (st, alice_signup) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({
            "email": "Alice@Example.com",
            "password": "alice-password-123",
            "display_name": "Alice"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{alice_signup}");
    let alice_tok = alice_signup["token"].as_str().unwrap().to_string();
    let alice_id = alice_signup["user"]["id"].as_str().unwrap().to_string();
    let alice_path = format!("users/{alice_id}");
    assert_eq!(alice_signup["user"]["email"], "alice@example.com");
    assert!(alice_signup["user"].get("password").is_none());
    assert!(alice_signup["user"].get("password_hash").is_none());

    // Duplicate email (case-insensitive) -> 409; short password -> 400.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "alice@example.com", "password": "another-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "short@example.com", "password": "123" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // `GET /v1/auth/me` reports accurate user & superuser context.
    let (st, alice_me) = call(&router, "GET", "/v1/auth/me", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{alice_me}");
    assert_eq!(alice_me["kind"], "user");
    assert_eq!(alice_me["principal"], alice_path);
    assert_eq!(alice_me["is_superuser"], false);
    assert_eq!(alice_me["has_password"], true);

    let (st, su_me) = call(&router, "GET", "/v1/auth/me", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{su_me}");
    assert_eq!(su_me["kind"], "superuser");
    assert_eq!(su_me["is_superuser"], true);

    // 4. `signup_mode: "closed"` blocks signup; `"invite_only"` enforces one-time email-bound invite token.
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/auth/settings",
        Some(&su_tok),
        Some(json!({ "signup_mode": "closed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "bob@example.com", "password": "bob-password-123" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/auth/settings",
        Some(&su_tok),
        Some(json!({ "signup_mode": "invite_only" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, inv) = call(
        &router,
        "POST",
        "/v1/auth:createInvite",
        Some(&su_tok),
        Some(json!({ "email": "bob@example.com" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv}");
    let inv_tok = inv["token"].as_str().unwrap().to_string();

    // Wrong email for invite -> 403.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "eve@example.com", "password": "eve-password-123", "invite_token": inv_tok })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Matching email -> 200; replay of invite -> 403.
    let (st, bob_signup) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({
            "email": "bob@example.com",
            "password": "bob-password-123",
            "display_name": "Bob",
            "invite_token": inv_tok
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bob_signup}");
    let bob_id = bob_signup["user"]["id"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "bob2@example.com", "password": "bob-password-123", "invite_token": inv_tok })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 5. Permissions v2 default `users` isolation: Alice can read/update her own `bio`,
    //    cannot set `email_verified: true`, and cannot see Bob!
    let (st, alice_upd) = call(
        &router,
        "PATCH",
        &format!("/v1/users/{alice_id}"),
        Some(&alice_tok),
        Some(json!({ "bio": "Builds with Homestead" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{alice_upd}");
    assert_eq!(alice_upd["bio"], "Builds with Homestead");

    let (st, _) = call(
        &router,
        "PATCH",
        &format!("/v1/users/{alice_id}"),
        Some(&alice_tok),
        Some(json!({ "email_verified": true })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/users/{bob_id}"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 6. Password change, password reset, impersonation, and instant revocation.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:changePassword",
        Some(&alice_tok),
        Some(json!({
            "current_password": "alice-password-123",
            "new_password": "alice-new-password-456"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, alice_login2) = call(
        &router,
        "POST",
        "/v1/auth:signInWithPassword",
        None,
        Some(json!({ "email": "alice@example.com", "password": "alice-new-password-456" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{alice_login2}");

    // Superuser mints password reset token -> confirm resets password and revokes Alice's sessions.
    let (st, rst) = call(
        &router,
        "POST",
        &format!("/v1/users/{alice_id}:createPasswordResetToken"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rst}");
    let reset_tok = rst["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth:confirmPasswordReset",
        None,
        Some(json!({ "token": reset_tok, "new_password": "alice-reset-password-789" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Old session token was revoked by password reset!
    let (st, _) = call(&router, "GET", "/v1/auth/me", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Superuser impersonation mints short-lived user session acting strictly as Bob.
    let (st, imp) = call(
        &router,
        "POST",
        &format!("/v1/users/{bob_id}:impersonate"),
        Some(&su_tok),
        Some(json!({ "ttl_seconds": 300 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{imp}");
    let imp_tok = imp["token"].as_str().unwrap().to_string();
    let (st, imp_me) = call(&router, "GET", "/v1/auth/me", Some(&imp_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imp_me["principal"], format!("users/{bob_id}"));
    assert_eq!(imp_me["is_superuser"], false);
    // Impersonated Bob cannot access superuser routes.
    let (st, _) = call(&router, "GET", "/v1/superusers", Some(&imp_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Disabling Bob immediately invalidates Bob's impersonation token too!
    let (st, _) = call(
        &router,
        "PATCH",
        &format!("/v1/users/{bob_id}"),
        Some(&su_tok),
        Some(json!({ "disabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/auth/me", Some(&imp_tok), None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 7. Agentic anti-escalation guardrails:
    //    - Attenuated token minted from superuser loses `is_superuser` and cannot call `/v1/superusers` or `/v1/auth/settings`.
    let (st, atten) = call(
        &router,
        "POST",
        "/v1/tokens:attenuate",
        Some(&su_tok),
        Some(json!({ "scopes": ["*:read"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{atten}");
    let atten_tok = atten["token"].as_str().unwrap().to_string();
    let (st, atten_me) = call(&router, "GET", "/v1/auth/me", Some(&atten_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(atten_me["is_superuser"], false);
    let (st, _) = call(&router, "GET", "/v1/superusers", Some(&atten_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&router, "GET", "/v1/auth/settings", Some(&atten_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    //    - Dedicated agent client (`client_kind: "agent"`) is hard-blocked on all privileged auth routes.
    let (st, bot) = call(
        &router,
        "POST",
        "/v1/apps?id=triage-bot",
        Some(&su_tok),
        Some(json!({
            "display_name": "Triage Bot",
            "client_kind": "agent",
            "scopes": ["*:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bot}");
    let (st, bot_issued) = call(
        &router,
        "POST",
        "/v1/apps/triage-bot:issueToken",
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bot_issued}");
    let bot_tok = bot_issued["token"].as_str().unwrap().to_string();
    for (m, p, b) in [
        ("GET", "/v1/superusers", None),
        ("GET", "/v1/auth/settings", None),
        (
            "POST",
            &format!("/v1/users/{alice_id}:impersonate"),
            Some(json!({})),
        ),
        (
            "POST",
            &format!("/v1/users/{alice_id}:setPassword"),
            Some(json!({ "password": "hacked-password-123" })),
        ),
    ] {
        let (st, _) = call(&router, m, p, Some(&bot_tok), b).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "agent must be blocked on {m} {p}");
    }

    // 8. OpenAPI 3.1 documents Auth v2 paths.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    for p in [
        "/v1/auth/config",
        "/v1/auth/settings",
        "/v1/auth/me",
        "/v1/auth:signUp",
        "/v1/auth:signInWithPassword",
        "/v1/superusers:bootstrap",
        "/v1/superusers:signInWithPassword",
        "/v1/users/{id}:impersonate",
    ] {
        assert!(spec["paths"].get(p).is_some(), "missing OpenAPI path {p}");
    }
}

#[tokio::test]
async fn homestead_external_oauth2_oidc_pkce_linking_signup_modes_and_unlink_guard() {
    use axum::routing::{get, post};
    use std::sync::{Arc, Mutex};

    // Start a tiny local mock OIDC provider returning whichever profile the test sets.
    let mock_profile: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!({
        "sub": "ext-alice-1",
        "email": "alice-oauth@example.com",
        "email_verified": true,
        "name": "Alice OAuth",
        "picture": "https://example.com/alice.png"
    })));
    let captured_verifiers: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let prof_for_ui = mock_profile.clone();
    let ver_for_tok = captured_verifiers.clone();

    let mock_idp = axum::Router::new()
        .route(
            "/token",
            post(move |body: axum::body::Bytes| {
                let ver = ver_for_tok.clone();
                async move {
                    let s = String::from_utf8_lossy(&body);
                    for pair in s.split('&') {
                        if let Some((k, v)) = pair.split_once('=') {
                            if k == "code_verifier" {
                                ver.lock().unwrap().push(v.to_string());
                            }
                        }
                    }
                    axum::Json(json!({ "access_token": "mock_ext_access_tok", "token_type": "Bearer" }))
                }
            }),
        )
        .route(
            "/userinfo",
            get(move || {
                let p = prof_for_ui.clone();
                async move { axum::Json(p.lock().unwrap().clone()) }
            }),
        );

    let idp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let idp_addr = idp_listener.local_addr().unwrap();
    let idp_base = format!("http://{idp_addr}");
    tokio::spawn(async move {
        let _ = axum::serve(idp_listener, mock_idp).await;
    });

    let hub = Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({ "email": "ops@example.com", "password": "super-secret-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let su_tok = boot["token"].as_str().unwrap().to_string();

    // 1. Configure external OIDC provider; verify secret is never returned.
    let (st, prov) = call(
        &router,
        "POST",
        "/v1/auth/oauth/providers",
        Some(&su_tok),
        Some(json!({
            "id": "acme",
            "kind": "oidc",
            "display_name": "Acme SSO",
            "client_id": "acme-cid",
            "client_secret": "top-secret-value",
            "auth_url": format!("{idp_base}/authorize"),
            "token_url": format!("{idp_base}/token"),
            "userinfo_url": format!("{idp_base}/userinfo"),
            "enabled": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{prov}");
    assert_eq!(prov["has_client_secret"], true);
    assert!(prov.get("client_secret").is_none(), "client_secret must never serialize: {prov}");

    // Public `/v1/auth/config` advertises `acme` without secrets.
    let (st, cfg) = call(&router, "GET", "/v1/auth/config", None, None).await;
    assert_eq!(st, StatusCode::OK, "{cfg}");
    assert_eq!(cfg["oauth_providers"][0]["id"], "acme");
    assert!(cfg["oauth_providers"][0].get("client_secret").is_none());

    // 2. Open-redirect guard rejects foreign URLs; superusers cannot link external OAuth2.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth/oauth/acme:start",
        None,
        Some(json!({ "redirect_to": "https://evil.example/steal" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/auth/oauth/acme:start",
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 3. Full OAuth2 + PKCE S256 sign-up flow creates `users/{id}` and returns a user session.
    let (st, start1) = call(
        &router,
        "POST",
        "/v1/auth/oauth/acme:start",
        None,
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{start1}");
    let state1 = start1["state"].as_str().unwrap().to_string();
    assert!(start1["authorization_url"]
        .as_str()
        .unwrap()
        .contains("code_challenge_method=S256"));

    let (st, cb1) = call(
        &router,
        "GET",
        &format!("/v1/auth/oauth/acme/callback?code=code-1&state={state1}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cb1}");
    assert_eq!(cb1["created"], true);
    assert_eq!(cb1["user"]["email"], "alice-oauth@example.com");
    assert_eq!(cb1["user"]["email_verified"], true);
    let alice_tok = cb1["token"].as_str().unwrap().to_string();
    let alice_id = cb1["user"]["id"].as_str().unwrap().to_string();
    assert!(
        !captured_verifiers.lock().unwrap().is_empty(),
        "PKCE code_verifier must be sent on token exchange"
    );

    // Replaying the single-use `state` fails (401).
    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/auth/oauth/acme/callback?code=code-1&state={state1}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 4. Second OAuth sign-in returns the same user (`created: false`).
    let (st, start2) = call(&router, "POST", "/v1/auth/oauth/acme:start", None, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let state2 = start2["state"].as_str().unwrap().to_string();
    let (st, cb2) = call(
        &router,
        "GET",
        &format!("/v1/auth/oauth/acme/callback?code=code-2&state={state2}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{cb2}");
    assert_eq!(cb2["created"], false);
    assert_eq!(cb2["user"]["id"], alice_id);

    // 5. Unlink guard: Alice has no password -> cannot unlink her last login method (412).
    let (st, idents) = call(&router, "GET", "/v1/auth/identities", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{idents}");
    let ident_id = idents["results"][0]["id"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/v1/auth/identities/{ident_id}"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);

    // Once Alice gets a password, unlinking succeeds!
    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/users/{alice_id}:setPassword"),
        Some(&su_tok),
        Some(json!({ "password": "alice-pw-after-oauth", "revoke_sessions": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "DELETE",
        &format!("/v1/auth/identities/{ident_id}"),
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 6. Unverified email matching an existing password user must NOT auto-link (409)!
    *mock_profile.lock().unwrap() = json!({
        "sub": "ext-hijack-1",
        "email": "alice-oauth@example.com",
        "email_verified": false,
        "name": "Unverified Attacker"
    });
    let (st, start3) = call(&router, "POST", "/v1/auth/oauth/acme:start", None, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let state3 = start3["state"].as_str().unwrap().to_string();
    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/auth/oauth/acme/callback?code=code-3&state={state3}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // 7. `signup_mode: "closed"` blocks new OAuth user sign-up (403).
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/auth/settings",
        Some(&su_tok),
        Some(json!({ "signup_mode": "closed" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    *mock_profile.lock().unwrap() = json!({
        "sub": "ext-new-person-99",
        "email": "newcomer@example.com",
        "email_verified": true,
        "name": "Newcomer"
    });
    let (st, start4) = call(&router, "POST", "/v1/auth/oauth/acme:start", None, Some(json!({}))).await;
    assert_eq!(st, StatusCode::OK);
    let state4 = start4["state"].as_str().unwrap().to_string();
    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/auth/oauth/acme/callback?code=code-4&state={state4}"),
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn homestead_rfc8628_device_flow_scope_narrowing_cel_attenuation_denial_and_agent_guardrails() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({ "email": "ops@example.com", "password": "super-secret-password" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let su_tok = boot["token"].as_str().unwrap().to_string();

    // Register `tasks` collection with open vs done tasks.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&su_tok),
        Some(json!({
            "name": "tasks",
            "id_prefix": "tk",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "done", "kind": "bool", "required": false }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-open",
        Some(&su_tok),
        Some(json!({ "title": "Open item", "done": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks?id=tk-done",
        Some(&su_tok),
        Some(json!({ "title": "Archived item", "done": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. OAuth server metadata advertises RFC 8628 device endpoint & grant type.
    let (st, meta) = call(
        &router,
        "GET",
        "/.well-known/oauth-authorization-server",
        None,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{meta}");
    assert!(meta["device_authorization_endpoint"]
        .as_str()
        .unwrap()
        .ends_with("/oauth/device/authorize"));
    assert!(meta["grant_types_supported"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g == homestead_core::DEVICE_GRANT_TYPE));

    // 2. Agent starts RFC 8628 device flow requesting `tasks:read tasks:write`.
    let (st, started) = call(
        &router,
        "POST",
        "/oauth/device/authorize",
        None,
        Some(json!({
            "client_id": "nightly-cli",
            "client_name": "Nightly CLI Agent",
            "scope": "tasks:read tasks:write",
            "ttl_seconds": 1800
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{started}");
    let device_code = started["device_code"].as_str().unwrap().to_string();
    let user_code = started["user_code"].as_str().unwrap().to_string();
    assert!(started["verification_uri_complete"]
        .as_str()
        .unwrap()
        .contains(&user_code));

    // 3. Polling before human approval returns RFC 8628 `authorization_pending`.
    let (st, pending_err) = call(
        &router,
        "POST",
        "/oauth/token",
        None,
        Some(json!({
            "grant_type": homestead_core::DEVICE_GRANT_TYPE,
            "device_code": device_code,
            "client_id": "nightly-cli"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{pending_err}");
    assert_eq!(pending_err["error"], "authorization_pending");

    // 4. Superuser inspects, narrows scopes to read-only, and attaches CEL `record.done == false`.
    let (st, info) = call(
        &router,
        "GET",
        &format!("/v1/device-authorizations/{user_code}"),
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{info}");
    assert_eq!(info["status"], "pending");
    assert_eq!(info["client_name"], "Nightly CLI Agent");

    let (st, approved) = call(
        &router,
        "POST",
        &format!("/v1/device-authorizations/{user_code}:approve"),
        Some(&su_tok),
        Some(json!({
            "scopes": ["tasks:read"],
            "ttl_seconds": 900,
            "cel_constraint": "record.done == false"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "approved");

    // 5. Polling now returns scoped, attenuated `is_agent = true` token; second poll fails (`expired_token`).
    let (st, tok_res) = call(
        &router,
        "POST",
        "/oauth/token",
        None,
        Some(json!({
            "grant_type": homestead_core::DEVICE_GRANT_TYPE,
            "device_code": device_code,
            "client_id": "nightly-cli"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tok_res}");
    assert_eq!(tok_res["is_agent"], true);
    assert_eq!(tok_res["scope"], "tasks:read");
    let agent_tok = tok_res["access_token"].as_str().unwrap().to_string();

    let (st, replay_err) = call(
        &router,
        "POST",
        "/oauth/token",
        None,
        Some(json!({
            "grant_type": homestead_core::DEVICE_GRANT_TYPE,
            "device_code": device_code,
            "client_id": "nightly-cli"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(replay_err["error"], "expired_token");

    // 6. Verify minted token identity, CEL attenuation, scope narrowing, and anti-escalation guardrails.
    let (st, agent_me) = call(&router, "GET", "/v1/auth/me", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{agent_me}");
    assert_eq!(agent_me["is_agent"], true);
    assert_eq!(agent_me["is_superuser"], false);

    // Can list `tasks`, seeing ONLY `tk-open` (CEL `record.done == false` enforced!).
    let (st, list_res) = call(&router, "GET", "/v1/tasks", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{list_res}");
    let ids: Vec<&str> = list_res["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["tk-open"]);

    // Narrowed scope blocks writes (403) and superuser routes (403).
    let (st, _) = call(
        &router,
        "POST",
        "/v1/tasks",
        Some(&agent_tok),
        Some(json!({ "title": "Should fail" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&router, "GET", "/v1/superusers", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 7. Agent cannot approve another device authorization (`403`), and human denial returns `access_denied`.
    let (st, started2) = call(
        &router,
        "POST",
        "/oauth/device/authorize",
        None,
        Some(json!({ "client_id": "other-bot", "scope": "tasks:read" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let dc2 = started2["device_code"].as_str().unwrap().to_string();
    let uc2 = started2["user_code"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/device-authorizations/{uc2}:approve"),
        Some(&agent_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/device-authorizations/{uc2}:deny"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, denied_err) = call(
        &router,
        "POST",
        "/oauth/token",
        None,
        Some(json!({
            "grant_type": homestead_core::DEVICE_GRANT_TYPE,
            "device_code": dc2,
            "client_id": "other-bot"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(denied_err["error"], "access_denied");

    // 8. End-user cannot delegate `schema:write` via device flow (403).
    let (st, alice) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "alice@example.com", "password": "alice-password-123", "display_name": "Alice" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alice_tok = alice["token"].as_str().unwrap().to_string();

    let (st, started3) = call(
        &router,
        "POST",
        "/oauth/device/authorize",
        None,
        Some(json!({ "client_id": "sneaky-bot", "scope": "schema:write" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let uc3 = started3["user_code"].as_str().unwrap().to_string();
    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/device-authorizations/{uc3}:approve"),
        Some(&alice_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn homestead_lifecycle_hooks_pull_workers_http_proposals_outbox_and_mcp() {
    use std::sync::{Arc, Mutex as StdMutex};

    let store = Store::open_in_memory().unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8080".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    // 1. Bootstrap superuser + register `invoices` collection.
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "email": "op@example.com",
            "password": "operator-password-123",
            "display_name": "Operator"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let su_tok = boot["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&su_tok),
        Some(json!({
            "name": "invoices",
            "type_name": "invoice",
            "id_prefix": "iv",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "subtotal", "kind": "number", "required": true },
                { "name": "total_cents", "kind": "number", "required": true },
                { "name": "status", "kind": "string" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Create Pull Worker + `before_create` & `after_create` hooks.
    let (st, created_w) = call(
        &router,
        "POST",
        "/v1/workers",
        Some(&su_tok),
        Some(json!({ "id": "billing", "display_name": "Billing Worker" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created_w}");
    let worker_tok = created_w["token"].as_str().unwrap().to_string();
    assert!(worker_tok.starts_with("hbw_"));

    let (st, h_before) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&su_tok),
        Some(json!({
            "id": "invoice-guard",
            "collection": "invoices",
            "event": "before_create",
            "priority": 10,
            "transport": "pull",
            "worker_id": "billing",
            "timeout_ms": 5000,
            "failure_policy": "fail_closed",
            "mutates_fields": ["total_cents"],
            "can_require_proposal": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_before}");

    let (st, h_after) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&su_tok),
        Some(json!({
            "id": "invoice-after",
            "collection": "invoices",
            "event": "after_create",
            "priority": 20,
            "transport": "pull",
            "worker_id": "billing",
            "token_mode": "scoped",
            "token_scopes": ["invoices:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_after}");

    // 3. Introspection: `/v1/types/invoices` and `/v1/policies:explain` surface hooks.
    let (st, type_info) = call(&router, "GET", "/v1/types/invoices", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{type_info}");
    assert_eq!(type_info["hooks"].as_array().unwrap().len(), 2);

    let su_path = boot["superuser"]["path"].as_str().unwrap().to_string();
    let (st, explained) = call(
        &router,
        "POST",
        "/v1/policies:explain",
        Some(&su_tok),
        Some(json!({
            "actor": su_path,
            "verb": "create",
            "resource": "invoices"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{explained}");
    assert_eq!(explained["matched_hooks"][0]["id"], "invoice-guard");

    // 4. Offline worker with `fail_closed` fails fast with 503.
    let (st, offline_err) = call(
        &router,
        "POST",
        "/v1/invoices",
        Some(&su_tok),
        Some(json!({ "title": "Offline test", "subtotal": 100 })),
    )
    .await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE, "{offline_err}");

    // 5. Start live Pull Worker task handling both `before_create` and `after_create`.
    type AfterHit = (String, Option<String>);
    let after_seen: Arc<StdMutex<Vec<AfterHit>>> = Arc::new(StdMutex::new(Vec::new()));
    let after_seen_bg = after_seen.clone();
    let worker_router = router.clone();
    let worker_tok_bg = worker_tok.clone();
    let worker_handle = tokio::spawn(async move {
        for _ in 0..30 {
            let (st, polled) = call(
                &worker_router,
                "POST",
                "/v1/workers/billing:poll",
                Some(&worker_tok_bg),
                Some(json!({ "wait_ms": 2000, "max_items": 4 })),
            )
            .await;
            if st != StatusCode::OK {
                break;
            }
            let invs = polled["invocations"].as_array().cloned().unwrap_or_default();
            for inv in invs {
                let inv_id = inv["invocation_id"].as_str().unwrap().to_string();
                let lease = inv["lease_token"].as_str().unwrap().to_string();
                let kind = inv["kind"].as_str().unwrap();
                if kind == "before_create" {
                    let sub = inv["next"]["subtotal"].as_f64().unwrap_or(0.0);
                    let decision = if sub <= 0.0 {
                        json!({
                            "lease_token": lease,
                            "decision": "reject",
                            "status": 422,
                            "title": "Invalid subtotal",
                            "detail": "subtotal must be positive",
                            "field_errors": { "subtotal": "must be > 0" }
                        })
                    } else if sub >= 500.0 {
                        json!({
                            "lease_token": lease,
                            "decision": "require_proposal",
                            "title": "Approve large invoice",
                            "reason": "subtotal exceeds $500",
                            "patch": { "total_cents": (sub * 1.1) as i64 }
                        })
                    } else {
                        json!({
                            "lease_token": lease,
                            "decision": "mutate",
                            "patch": { "total_cents": (sub * 1.1) as i64 }
                        })
                    };
                    let _ = call(
                        &worker_router,
                        "POST",
                        &format!("/v1/invocations/{inv_id}:complete"),
                        Some(&worker_tok_bg),
                        Some(decision),
                    )
                    .await;
                } else if kind == "after_create" {
                    let rec_id = inv["record_id"].as_str().unwrap_or("").to_string();
                    let tok = inv["token"].as_str().map(str::to_string);
                    after_seen_bg.lock().unwrap().push((rec_id, tok));
                    let _ = call(
                        &worker_router,
                        "POST",
                        &format!("/v1/invocations/{inv_id}:complete"),
                        Some(&worker_tok_bg),
                        Some(json!({ "lease_token": lease, "status": "ok" })),
                    )
                    .await;
                }
            }
        }
    });

    // Wait briefly for poller to register.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // 5a. Mutate: `before_create` populates required `total_cents` (200 -> 220).
    let (st, created_inv) = call(
        &router,
        "POST",
        "/v1/invoices?id=iv-ok",
        Some(&su_tok),
        Some(json!({ "title": "Widgets", "subtotal": 200 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created_inv}");
    assert_eq!(created_inv["total_cents"], 220);

    // 5b. Reject: `before_create` aborts with 422 Problem Details + `field_errors`.
    let (st, rejected) = call(
        &router,
        "POST",
        "/v1/invoices",
        Some(&su_tok),
        Some(json!({ "title": "Bad", "subtotal": -5 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{rejected}");
    assert_eq!(rejected["field_errors"]["subtotal"], "must be > 0");

    // 5c. Dynamic `require_proposal`: escalates to 202 + Operation with enriched `total_cents: 990`.
    let (st, pending_op) = call(
        &router,
        "POST",
        "/v1/invoices?id=iv-big",
        Some(&su_tok),
        Some(json!({ "title": "Enterprise", "subtotal": 900 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{pending_op}");
    assert_eq!(pending_op["done"], false);
    let prop_id = pending_op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap()
        .to_string();
    let (st, prop_detail) = call(
        &router,
        "GET",
        &format!("/v1/proposals/{prop_id}"),
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{prop_detail}");
    assert_eq!(prop_detail["changes"][0]["body"]["total_cents"], 990);

    // Approving the proposal commits the enriched record and enqueues `after_create`.
    let (st, approved) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["operation"]["response"]["total_cents"], 990);

    // 5d. MCP `create_record` hits the exact same `before_create` hook!
    let (st, mcp_res) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "create_record",
                "arguments": {
                    "collection": "invoices",
                    "id": "iv-mcp",
                    "body": { "title": "From MCP", "subtotal": 100 }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_res}");
    let mcp_text = mcp_res["result"]["content"][0]["text"].as_str().unwrap();
    let mcp_rec: Value = serde_json::from_str(mcp_text).unwrap();
    assert_eq!(mcp_rec["total_cents"], 110);

    // Wait for async `after_create` outbox deliveries (iv-ok, iv-big, iv-mcp) and check `hbi_` loop suppression.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let seen = after_seen.lock().unwrap().clone();
    assert!(seen.iter().any(|(id, _)| id == "iv-ok"), "seen={seen:?}");
    assert!(seen.iter().any(|(id, _)| id == "iv-big"), "seen={seen:?}");
    assert!(seen.iter().any(|(id, _)| id == "iv-mcp"), "seen={seen:?}");
    let hbi_tok = seen
        .iter()
        .find_map(|(_, t)| t.clone())
        .expect("after_create should carry scoped hbi_ token");
    assert!(hbi_tok.starts_with("hbi_"));

    // Writing with the `after_create` hook's `hbi_` token must NOT re-trigger `invoice-after` (self-trigger suppressed)!
    let count_before_loop = after_seen.lock().unwrap().len();
    let (st, loop_rec) = call(
        &router,
        "POST",
        "/v1/invoices?id=iv-from-hook",
        Some(&hbi_tok),
        Some(json!({ "title": "Loop Test", "subtotal": 50 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{loop_rec}");
    assert_eq!(loop_rec["total_cents"], 55); // `before_create` still ran (different hook!)
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(
        after_seen.lock().unwrap().len(),
        count_before_loop,
        "invoice-after must not self-trigger on writes made with its own hbi_ token"
    );

    worker_handle.abort();

    // 6. Direct HTTP transport with HMAC-SHA256 signature verification (`before_update` + async `after_update`).
    let secret = "whsec_test_hmac_key_123";
    let http_after_hits: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let http_after_hits_srv = http_after_hits.clone();
    let mock_app = axum::Router::new()
        .route(
            "/before-update",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| async move {
                let ts: i64 = headers
                    .get("x-homestead-timestamp")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse().ok())
                    .unwrap();
                let sig = headers
                    .get("x-homestead-signature")
                    .and_then(|v| v.to_str().ok())
                    .unwrap();
                let expected = homestead_server::hooks_runtime::sign_hmac_sha256(secret, ts, &body);
                assert_eq!(sig, expected, "HMAC-SHA256 signature mismatch");
                axum::Json(json!({
                    "decision": "mutate",
                    "patch": { "status": "http_verified" }
                }))
            }),
        )
        .route(
            "/after-update",
            axum::routing::post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let hits = http_after_hits_srv.clone();
                async move {
                    let ts: i64 = headers
                        .get("x-homestead-timestamp")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse().ok())
                        .unwrap();
                    let sig = headers
                        .get("x-homestead-signature")
                        .and_then(|v| v.to_str().ok())
                        .unwrap();
                    let expected =
                        homestead_server::hooks_runtime::sign_hmac_sha256(secret, ts, &body);
                    assert_eq!(sig, expected);
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    hits.lock()
                        .unwrap()
                        .push(v["record_id"].as_str().unwrap_or("").to_string());
                    axum::Json(json!({ "status": "ok" }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    let (st, _) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&su_tok),
        Some(json!({
            "id": "http-before-upd",
            "collection": "invoices",
            "event": "before_update",
            "transport": "http",
            "http_url": format!("http://{addr}/before-update"),
            "http_secret": secret,
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&su_tok),
        Some(json!({
            "id": "http-after-upd",
            "collection": "invoices",
            "event": "after_update",
            "transport": "http",
            "http_url": format!("http://{addr}/after-update"),
            "http_secret": secret,
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, patched) = call(
        &router,
        "PATCH",
        "/v1/invoices/iv-ok",
        Some(&su_tok),
        Some(json!({ "title": "Widgets v2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["status"], "http_verified");

    // Background HTTP outbox dispatcher delivers `after_update` with verified HMAC signature.
    for _ in 0..20 {
        if !http_after_hits.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(http_after_hits.lock().unwrap().as_slice(), &["iv-ok"]);
    mock_handle.abort();

    // 7. Agent guardrail: an agent token (`is_agent = true`) gets 403 on `/v1/workers` and `/v1/hooks`.
    let (st, app_res) = call(
        &router,
        "POST",
        "/v1/apps?id=bot-one",
        Some(&su_tok),
        Some(json!({
            "display_name": "Bot One",
            "client_kind": "agent",
            "scopes": ["invoices:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{app_res}");
    let (st, tok_res) = call(
        &router,
        "POST",
        "/v1/apps/bot-one:issueToken",
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tok_res}");
    let bot_tok = tok_res["token"].as_str().unwrap().to_string();
    let (st, _) = call(&router, "GET", "/v1/workers", Some(&bot_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = call(&router, "GET", "/v1/hooks", Some(&bot_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn homestead_custom_actions_sync_async_proposals_openapi_and_mcp() {
    use http_body_util::BodyExt;
    use std::sync::Arc;
    use tower::ServiceExt;

    let store = Store::open_in_memory().unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8080".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    // 1. Bootstrap superuser + collection + sample invoice + worker.
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "email": "op@example.com",
            "password": "operator-password-123",
            "display_name": "Operator"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let su_tok = boot["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&su_tok),
        Some(json!({
            "name": "invoices",
            "type_name": "invoice",
            "id_prefix": "iv",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "total_cents", "kind": "number" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/invoices?id=iv1",
        Some(&su_tok),
        Some(json!({ "title": "Starter Plan", "total_cents": 4900 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, created_w) = call(
        &router,
        "POST",
        "/v1/workers",
        Some(&su_tok),
        Some(json!({ "id": "billing", "display_name": "Billing Worker" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let worker_tok = created_w["token"].as_str().unwrap().to_string();

    // Attach one hook so we also verify `x-homestead-hooks` in OpenAPI.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&su_tok),
        Some(json!({
            "id": "iv-audit",
            "collection": "invoices",
            "event": "after_create",
            "transport": "pull",
            "worker_id": "billing"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Register sync record action `invoices/{id}:void` (Pull Worker, requires proposal for agents).
    let (st, void_act) = call(
        &router,
        "POST",
        "/v1/actions",
        Some(&su_tok),
        Some(json!({
            "id": "invoices-void",
            "name": "void",
            "scope": "record",
            "collection": "invoices",
            "display_name": "Void Invoice",
            "description": "Voids an invoice with a required reason",
            "execution_mode": "sync",
            "input_schema": {
                "type": "object",
                "required": ["reason"],
                "properties": {
                    "reason": { "type": "string" }
                }
            },
            "output_schema": {
                "type": "object",
                "properties": {
                    "voided": { "type": "boolean" },
                    "invoice_id": { "type": "string" }
                }
            },
            "transport": "pull",
            "worker_id": "billing",
            "allow_cel": "actor.is_authenticated == true",
            "require_proposal_cel": "actor.is_agent == true",
            "expose_mcp": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{void_act}");

    // 3. Start mock HTTP server for async collection action `invoices:reconcile`.
    let mock_http = axum::Router::new().route(
        "/reconcile",
        axum::routing::post(|body: axum::body::Bytes| async move {
            let v: Value = serde_json::from_slice(&body).unwrap();
            let batch = v["input"]["batch"].as_str().unwrap_or("default");
            axum::Json(json!({
                "output": { "reconciled": true, "batch": batch }
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_http).await;
    });

    let (st, rec_act) = call(
        &router,
        "POST",
        "/v1/actions",
        Some(&su_tok),
        Some(json!({
            "id": "invoices-reconcile",
            "name": "reconcile",
            "scope": "collection",
            "collection": "invoices",
            "display_name": "Reconcile Invoices",
            "execution_mode": "async",
            "input_schema": {
                "type": "object",
                "properties": { "batch": { "type": "string" } }
            },
            "transport": "http",
            "http_url": format!("http://{addr}/reconcile"),
            "allow_cel": "actor.is_superuser == true",
            "expose_mcp": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rec_act}");

    // Start live Pull Worker handling `invoices-void`.
    let worker_router = router.clone();
    let worker_tok_bg = worker_tok.clone();
    let worker_handle = tokio::spawn(async move {
        for _ in 0..20 {
            let (st, polled) = call(
                &worker_router,
                "POST",
                "/v1/workers/billing:poll",
                Some(&worker_tok_bg),
                Some(json!({ "wait_ms": 2000, "max_items": 4 })),
            )
            .await;
            if st != StatusCode::OK {
                break;
            }
            for inv in polled["invocations"].as_array().cloned().unwrap_or_default() {
                let inv_id = inv["invocation_id"].as_str().unwrap().to_string();
                let lease = inv["lease_token"].as_str().unwrap().to_string();
                let rid = inv["record_id"].as_str().unwrap_or("").to_string();
                let reason = inv["input"]["reason"].as_str().unwrap_or("").to_string();
                let _ = call(
                    &worker_router,
                    "POST",
                    &format!("/v1/invocations/{inv_id}:complete"),
                    Some(&worker_tok_bg),
                    Some(json!({
                        "lease_token": lease,
                        "output": { "voided": true, "invoice_id": rid, "reason": reason }
                    })),
                )
                .await;
            }
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // 4. Sync record action: validates required input (`400`) and succeeds (`200`).
    let (st, bad_in) = call(
        &router,
        "POST",
        "/v1/invoices/iv1:void",
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_in}");

    let (st, voided) = call(
        &router,
        "POST",
        "/v1/invoices/iv1:void",
        Some(&su_tok),
        Some(json!({ "reason": "duplicate charge" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{voided}");
    assert_eq!(voided["voided"], true);
    assert_eq!(voided["invoice_id"], "iv1");
    assert_eq!(voided["reason"], "duplicate charge");

    // 5. Unauthorized end-user denied (`403`) on superuser-only action `invoices:reconcile`.
    let (st, u_res) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({ "email": "bob@example.com", "password": "bob-password-123", "display_name": "Bob" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bob_tok = u_res["token"].as_str().unwrap().to_string();
    let (st, _) = call(
        &router,
        "POST",
        "/v1/invoices:reconcile",
        Some(&bob_tok),
        Some(json!({ "batch": "q4" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 6. Async collection action returns `202 Accepted` + Operation and completes via HTTP dispatcher.
    let (st, async_op) = call(
        &router,
        "POST",
        "/v1/invoices:reconcile",
        Some(&su_tok),
        Some(json!({ "batch": "q4" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{async_op}");
    assert_eq!(async_op["done"], false);
    let op_id = async_op["id"].as_str().unwrap().to_string();
    let mut final_op = async_op;
    for _ in 0..30 {
        let (st, cur) = call(
            &router,
            "GET",
            &format!("/v1/operations/{op_id}"),
            Some(&su_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if cur["done"] == true {
            final_op = cur;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(final_op["done"], true, "{final_op}");
    assert_eq!(final_op["response"]["reconciled"], true);
    assert_eq!(final_op["response"]["batch"], "q4");

    // 7. MCP `initialize` + `tools/list` exposes custom actions; `GET /mcp` SSE emits `notifications/tools/list_changed`.
    let init_req = axum::http::Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("Authorization", format!("Bearer {su_tok}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(axum::body::Body::from(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}).to_string(),
        ))
        .unwrap();
    let init_resp = router.clone().oneshot(init_req).await.unwrap();
    assert_eq!(init_resp.status(), StatusCode::OK);
    let mcp_session = init_resp
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let init_body: Value =
        serde_json::from_slice(&init_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(init_body["result"]["capabilities"]["tools"]["listChanged"], true);

    let (st, listed_tools) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{listed_tools}");
    let tool_names: Vec<&str> = listed_tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"action_invoices_void"), "{tool_names:?}");
    assert!(tool_names.contains(&"action_invoices_reconcile"), "{tool_names:?}");

    // Open MCP SSE stream and create a new global action -> verify `notifications/tools/list_changed`.
    let sse_req = axum::http::Request::builder()
        .method("GET")
        .uri("/mcp")
        .header("Authorization", format!("Bearer {su_tok}"))
        .header("Accept", "text/event-stream")
        .header("Mcp-Session-Id", &mcp_session)
        .body(axum::body::Body::empty())
        .unwrap();
    let sse_resp = router.clone().oneshot(sse_req).await.unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse_body = sse_resp.into_body();
    // Consume initial `: ready` frame.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), sse_body.frame())
        .await
        .unwrap();

    let (st, global_act) = call(
        &router,
        "POST",
        "/v1/actions",
        Some(&su_tok),
        Some(json!({
            "id": "healthcheck",
            "name": "healthcheck",
            "scope": "global",
            "transport": "pull",
            "worker_id": "billing",
            "allow_cel": "actor.is_authenticated == true",
            "expose_mcp": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{global_act}");

    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), sse_body.frame())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let text = String::from_utf8_lossy(frame.data_ref().unwrap()).to_string();
    assert!(
        text.contains("notifications/tools/list_changed"),
        "expected tools/list_changed notification, got: {text}"
    );

    // 8. MCP `tools/call` on `action_invoices_void` hits `require_proposal_cel: actor.is_agent == true`,
    //    auto-subscribes SSE to the pending Operation, and human approval dispatches it to the worker!
    let call_req = axum::http::Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("Authorization", format!("Bearer {su_tok}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("Mcp-Session-Id", &mcp_session)
        .body(axum::body::Body::from(
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "action_invoices_void",
                    "arguments": { "record_id": "iv1", "reason": "agent requested" }
                }
            })
            .to_string(),
        ))
        .unwrap();
    let call_resp = router.clone().oneshot(call_req).await.unwrap();
    assert_eq!(call_resp.status(), StatusCode::OK);
    let call_json: Value =
        serde_json::from_slice(&call_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let op_from_mcp: Value =
        serde_json::from_str(call_json["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(op_from_mcp["done"], false, "{op_from_mcp}");
    let prop_id = op_from_mcp["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap()
        .to_string();
    let mcp_op_id = op_from_mcp["id"].as_str().unwrap().to_string();

    // Human approves the action proposal -> Pull Worker executes `void` -> Operation flips `done: true`!
    let (st, approved) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");

    let mut completed_mcp_op = json!({});
    for _ in 0..30 {
        let (st, cur) = call(
            &router,
            "GET",
            &format!("/v1/operations/{mcp_op_id}"),
            Some(&su_tok),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if cur["done"] == true {
            completed_mcp_op = cur;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(completed_mcp_op["done"], true, "{completed_mcp_op}");
    assert_eq!(completed_mcp_op["response"]["voided"], true);
    assert_eq!(completed_mcp_op["response"]["reason"], "agent requested");

    // 9. OpenAPI 3.1 includes custom action paths and `x-homestead-hooks`.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["paths"]["/v1/invoices/{id}:void"]["post"].is_object());
    assert!(spec["paths"]["/v1/invoices:reconcile"]["post"].is_object());
    assert!(spec["paths"]["/v1/actions/healthcheck:invoke"]["post"].is_object());
    assert_eq!(
        spec["components"]["schemas"]["Invoice"]["x-homestead-hooks"][0]["id"],
        "iv-audit"
    );

    worker_handle.abort();
    mock_handle.abort();
}

#[tokio::test]
async fn homestead_public_rust_library_builder_extensions_and_handle() {
    use homestead_server::{
        Homestead, HomesteadConfig, HomesteadHandle, LocalActionContext, LocalActionHandler,
        LocalActionSpec, LocalAfterChangeHook, LocalBeforeHook, LocalHookContext, McpExtension,
        RecordEvent,
    };
    use homestead_core::{
        ActionScope, BeforeHookDecision, Collection, Field, HookEvent, Kind, ListParams, Principal,
        SignupMode,
    };
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex as StdMutex};

    struct OrderTotalHook;
    impl LocalBeforeHook for OrderTotalHook {
        fn handle<'a>(
            &'a self,
            _hb: HomesteadHandle,
            ctx: LocalHookContext,
        ) -> Pin<Box<dyn Future<Output = homestead_core::Result<BeforeHookDecision>> + Send + 'a>>
        {
            Box::pin(async move {
                let qty = ctx.next["qty"].as_i64().unwrap_or(0);
                if qty <= 0 {
                    return Ok(BeforeHookDecision::Reject {
                        status: 422,
                        title: Some("Invalid quantity".into()),
                        detail: "qty must be positive".into(),
                        field_errors: None,
                    });
                }
                Ok(BeforeHookDecision::Mutate {
                    patch: json!({ "total_cents": qty * 500 }),
                })
            })
        }
    }

    struct AfterSpy(Arc<StdMutex<Vec<String>>>);
    impl LocalAfterChangeHook for AfterSpy {
        fn on_record_change<'a>(
            &'a self,
            _hb: HomesteadHandle,
            event: RecordEvent,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            Box::pin(async move {
                self.0
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}/{}", event.op, event.collection, event.record.id));
            })
        }
    }

    struct ShipAction;
    impl LocalActionHandler for ShipAction {
        fn invoke<'a>(
            &'a self,
            _hb: HomesteadHandle,
            ctx: LocalActionContext,
        ) -> Pin<Box<dyn Future<Output = homestead_core::Result<Value>> + Send + 'a>> {
            Box::pin(async move {
                Ok(json!({
                    "shipped": true,
                    "order_id": ctx.record_id,
                    "carrier": ctx.input["carrier"],
                }))
            })
        }
    }

    struct CustomMcp;
    impl McpExtension for CustomMcp {
        fn instructions_append(&self) -> Option<&str> {
            Some("Custom embedder instructions loaded.")
        }

        fn tools(&self, _hb: &HomesteadHandle, _who: &Principal) -> Vec<Value> {
            vec![json!({
                "name": "custom_ping",
                "description": "Custom embedder tool",
                "inputSchema": { "type": "object", "properties": {} }
            })]
        }

        fn call_tool<'a>(
            &'a self,
            _hb: &'a HomesteadHandle,
            _who: &'a Principal,
            name: &'a str,
            _args: &'a Value,
        ) -> Pin<Box<dyn Future<Output = Option<homestead_core::Result<Value>>> + Send + 'a>>
        {
            let matched = name == "custom_ping";
            Box::pin(async move {
                if matched {
                    Some(Ok(json!({ "pong": true })))
                } else {
                    None
                }
            })
        }

        fn resources(&self, _hb: &HomesteadHandle, _who: &Principal) -> Vec<Value> {
            vec![json!({
                "uri": "custom://guide",
                "name": "Embedder Guide",
                "mimeType": "text/markdown"
            })]
        }

        fn read_resource(
            &self,
            _hb: &HomesteadHandle,
            _who: &Principal,
            uri: &str,
        ) -> Option<Result<(String, String), String>> {
            if uri == "custom://guide" {
                Some(Ok(("text/markdown".into(), "# Custom Guide".into())))
            } else {
                None
            }
        }
    }

    let spy_log = Arc::new(StdMutex::new(Vec::<String>::new()));

    let server = Homestead::builder(HomesteadConfig::in_memory("http://localhost:8080"))
        .with_default_signup_mode(SignupMode::InviteOnly)
        .with_collection_preset(Collection {
            name: "orders".into(),
            parent: None,
            type_name: "order".into(),
            id_prefix: "or".into(),
            description: "Orders".into(),
            fields: vec![
                Field {
                    required: true,
                    ..Field::new("qty", Kind::number())
                },
                Field {
                    required: true,
                    ..Field::new("total_cents", Kind::number())
                },
            ],
            policy: None,
        })
        .with_group_preset("operators", "Operators", "Ops team")
        .with_capability("custom_embedder", true)
        .on_before_hook("order-total", "orders", HookEvent::BeforeCreate, Arc::new(OrderTotalHook))
        .on_after_change(Arc::new(AfterSpy(spy_log.clone())))
        .with_local_action(
            LocalActionSpec::new("ship", ActionScope::Record)
                .collection("orders")
                .description("Ships an order")
                .input_schema(json!({
                    "type": "object",
                    "required": ["carrier"],
                    "properties": { "carrier": { "type": "string" } }
                })),
            Arc::new(ShipAction),
        )
        .with_router(|hb: HomesteadHandle| {
            axum::Router::new().route(
                "/v1/custom/summary",
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    let hb = hb.clone();
                    async move {
                        let who = hb.auth().authenticate_headers(&headers).unwrap();
                        let listed = hb.records().list(&who, "orders", ListParams::default()).unwrap();
                        axum::Json(json!({ "order_count": listed.results.len() }))
                    }
                }),
            )
        })
        .with_mcp_extension(Arc::new(CustomMcp))
        .build()
        .unwrap();

    let router = server.router();

    // 1. Capabilities + InviteOnly signup mode + preset collection & group.
    let (st, caps) = call(&router, "GET", "/v1/capabilities", None, None).await;
    assert_eq!(st, StatusCode::OK, "{caps}");
    assert_eq!(caps["features"]["custom_embedder"], true);

    let (st, auth_cfg) = call(&router, "GET", "/v1/auth/config", None, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(auth_cfg["signup_mode"], "invite_only");

    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "email": "op@example.com",
            "password": "operator-password-123",
            "display_name": "Operator"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let su_tok = boot["token"].as_str().unwrap().to_string();

    let (st, grp) = call(&router, "GET", "/v1/groups/operators", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{grp}");

    // 2. In-process `LocalBeforeHook` mutates & rejects, and `LocalAfterChangeHook` fires.
    let (st, bad) = call(
        &router,
        "POST",
        "/v1/orders",
        Some(&su_tok),
        Some(json!({ "qty": 0 })),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");

    let (st, created) = call(
        &router,
        "POST",
        "/v1/orders?id=or1",
        Some(&su_tok),
        Some(json!({ "qty": 3 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created}");
    assert_eq!(created["total_cents"], 1500);

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(spy_log.lock().unwrap().as_slice(), &["create:orders/or1"]);

    // 3. Custom router using public `HomesteadHandle` works end-to-end.
    let (st, summary) = call(&router, "GET", "/v1/custom/summary", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{summary}");
    assert_eq!(summary["order_count"], 1);

    // 4. In-process `LocalActionHandler` works over REST, OpenAPI 3.1, and MCP.
    let (st, shipped) = call(
        &router,
        "POST",
        "/v1/orders/or1:ship",
        Some(&su_tok),
        Some(json!({ "carrier": "UPS" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{shipped}");
    assert_eq!(shipped["shipped"], true);
    assert_eq!(shipped["carrier"], "UPS");

    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(spec["paths"]["/v1/orders/{id}:ship"]["post"].is_object());

    // 5. `McpExtension` contributes custom tool, resource, and instructions.
    let (st, init) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(init["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("Custom embedder instructions loaded."));

    let (st, tools) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names.contains(&"custom_ping"), "{names:?}");
    assert!(names.contains(&"action_orders_ship"), "{names:?}");

    let (st, ping) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"custom_ping","arguments":{}}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ping}");
    assert!(ping["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("\"pong\": true"));

    let (st, res_read) = call(
        &router,
        "POST",
        "/mcp",
        Some(&su_tok),
        Some(json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":"custom://guide"}})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{res_read}");
    assert_eq!(res_read["result"]["contents"][0]["text"], "# Custom Guide");
}

#[tokio::test]
async fn homestead_cross_surface_authorization_parity_and_mcp_pagination() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-parity-123".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-parity-123",
            "homestead_name": "Parity Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();
    let admin_principal = setup["superuser"]["path"].as_str().unwrap().to_string();

    // 1. Register `secrets` collection with strict owner_and_grants, field redaction for agents,
    //    and proposal-gated deletes for agents.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "secrets",
            "type_name": "secret",
            "id_prefix": "sc",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "internal_pin", "kind": "string", "required": false }
            ],
            "policy": {
                "default_posture": "owner_and_grants",
                "delete": { "require_proposal": "actor.is_agent" },
                "fields": {
                    "internal_pin": {
                        "read": "!actor.is_agent"
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Create group `groups/team`, non-agent app `apps/sync-app`, and agent `apps/ai-bot`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/groups",
        Some(&admin),
        Some(json!({ "id": "team", "display_name": "Team" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=sync-app",
        Some(&admin),
        Some(json!({
            "display_name": "Sync App",
            "client_kind": "app",
            "scopes": ["secrets:write", "blobs:read"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, sync_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/sync-app:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let sync_tok = sync_tok_res["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=ai-bot",
        Some(&admin),
        Some(json!({
            "display_name": "AI Bot",
            "client_kind": "agent",
            "scopes": ["secrets:write", "blobs:read"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, agent_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/ai-bot:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let agent_tok = agent_tok_res["token"].as_str().unwrap().to_string();

    // Add both apps to `groups/team` so both can see `groups/team`-owned records and blobs.
    for member in ["apps/sync-app", "apps/ai-bot"] {
        let (st, _) = call(
            &router,
            "POST",
            "/v1/groups/team/members",
            Some(&admin),
            Some(json!({ "member": member })),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // 3. Seed 6 records owned by `groups/team`, hide `secrets/s2` from agents via explicit deny grant,
    //    and link `secrets/s1` -> `secrets/s2`.
    for (id, title, pin) in [
        ("s1", "Visible Alpha", "9999"),
        ("s2", "Hidden Beta", "8888"),
        ("s3", "Page Item 3", "3333"),
        ("s4", "Page Item 4", "4444"),
        ("s5", "Page Item 5", "5555"),
        ("s6", "Page Item 6", "6666"),
    ] {
        let (st, rec) = call(
            &router,
            "POST",
            &format!("/v1/secrets?id={id}"),
            Some(&admin),
            Some(json!({
                "title": title,
                "internal_pin": pin,
                "owner": "groups/team"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{rec}");
    }

    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "*",
            "resource": "secrets/s2",
            "verbs": ["*"],
            "effect": "deny",
            "condition": "actor.is_agent"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/links",
        Some(&admin),
        Some(json!({
            "from_path": "secrets/s1",
            "relation": "relates_to",
            "to_path": "secrets/s2"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Seed 3 blobs:
    //    - `b_team`: owned by `groups/team` (visible to both sync-app and agents)
    //    - `b_hidden`: owned by `groups/team` + deny grant when `actor.is_agent`
    //    - `b_granted`: owned by superuser + allow read grant to `groups/team`
    async fn upload_blob(router: &axum::Router, tok: &str, owner: &str, content: &str) -> String {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/v1/blobs?owner={owner}"))
            .header("authorization", format!("Bearer {tok}"))
            .header("content-type", "text/plain")
            .body(Body::from(content.to_string()))
            .unwrap();
        let res = router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        body["id"].as_str().unwrap().to_string()
    }

    let b_team = upload_blob(&router, &admin, "groups/team", "team-blob-body").await;
    let b_hidden = upload_blob(&router, &admin, "groups/team", "hidden-from-agents").await;
    let b_granted = upload_blob(&router, &admin, &admin_principal, "granted-blob-body").await;

    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "*",
            "resource": format!("blobs/{b_hidden}"),
            "verbs": ["*"],
            "effect": "deny",
            "condition": "actor.is_agent"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&admin),
        Some(json!({
            "subject": "groups/team",
            "resource": format!("blobs/{b_granted}"),
            "verbs": ["read"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 5. Non-agent REST (`apps/sync-app`) sees `internal_pin`, `s2`, link `s1 -> s2`, search hit, and all 3 blobs.
    let (st, s1_rest) = call(&router, "GET", "/v1/secrets/s1", Some(&sync_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{s1_rest}");
    assert_eq!(s1_rest["internal_pin"], "9999");

    let (st, s2_rest) = call(&router, "GET", "/v1/secrets/s2", Some(&sync_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{s2_rest}");

    let (st, search_rest) = call(&router, "GET", "/v1/search?q=9999", Some(&sync_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{search_rest}");
    assert_eq!(search_rest["results"].as_array().unwrap().len(), 1);

    let (st, links_rest) = call(
        &router,
        "GET",
        "/v1/links?path=secrets/s1",
        Some(&sync_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{links_rest}");
    assert_eq!(links_rest["results"].as_array().unwrap().len(), 1);

    let (st, blobs_rest) = call(&router, "GET", "/v1/blobs", Some(&sync_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{blobs_rest}");
    let rest_blob_ids: Vec<&str> = blobs_rest["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    assert!(rest_blob_ids.contains(&b_team.as_str()), "{rest_blob_ids:?}");
    assert!(rest_blob_ids.contains(&b_hidden.as_str()), "{rest_blob_ids:?}");
    assert!(rest_blob_ids.contains(&b_granted.as_str()), "{rest_blob_ids:?}");

    // 6. MCP with the EXACT SAME `apps/sync-app` token forces `actor.is_agent == true` across ALL tools!
    async fn mcp_call(router: &axum::Router, tok: &str, name: &str, args: Value) -> (bool, Value) {
        let (st, resp) = call(
            router,
            "POST",
            "/mcp",
            Some(tok),
            Some(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{resp}");
        let is_err = resp["result"]["isError"].as_bool().unwrap_or(false);
        let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
        let parsed = serde_json::from_str::<Value>(text).unwrap_or_else(|_| json!(text));
        (is_err, parsed)
    }

    // get_record("secrets/s1"): redacts `internal_pin` and hides link to `secrets/s2`.
    let (is_err, mcp_s1) = mcp_call(&router, &sync_tok, "get_record", json!({ "path": "secrets/s1" })).await;
    assert!(!is_err, "{mcp_s1}");
    assert!(mcp_s1["record"].get("internal_pin").is_none(), "MCP get_record must redact: {mcp_s1}");
    assert_eq!(mcp_s1["links"].as_array().unwrap().len(), 0, "MCP get_record must hide denied link: {mcp_s1}");

    // get_record("secrets/s2"): denied/not-found.
    let (is_err, mcp_s2) = mcp_call(&router, &sync_tok, "get_record", json!({ "path": "secrets/s2" })).await;
    assert!(is_err, "MCP get_record on agent-denied record must fail: {mcp_s2}");

    // list_records with redacted field filter: rejected (side-channel guard).
    let (is_err, mcp_filter_err) = mcp_call(
        &router,
        &sync_tok,
        "list_records",
        json!({ "collection": "secrets", "filter": "internal_pin == \"9999\"" }),
    )
    .await;
    assert!(is_err, "MCP list_records filter on redacted field must fail: {mcp_filter_err}");

    // search_records("9999"): 0 hits (redacted field never leaks via FTS).
    let (is_err, mcp_search) = mcp_call(&router, &sync_tok, "search_records", json!({ "query": "9999" })).await;
    assert!(!is_err, "{mcp_search}");
    assert_eq!(mcp_search["results"].as_array().unwrap().len(), 0, "{mcp_search}");

    // list_links("secrets/s1"): 0 links (endpoint `s2` hidden from agents).
    let (is_err, mcp_links) = mcp_call(&router, &sync_tok, "list_links", json!({ "path": "secrets/s1" })).await;
    assert!(!is_err, "{mcp_links}");
    assert_eq!(mcp_links["results"].as_array().unwrap().len(), 0, "{mcp_links}");

    // read_blob: `b_team` and `b_granted` succeed, `b_hidden` is denied!
    let (is_err, mcp_bt) = mcp_call(&router, &sync_tok, "read_blob", json!({ "blob": format!("blobs/{b_team}") })).await;
    assert!(!is_err, "b_team should be readable over MCP: {mcp_bt}");
    let (is_err, mcp_bg) = mcp_call(&router, &sync_tok, "read_blob", json!({ "blob": format!("blobs/{b_granted}") })).await;
    assert!(!is_err, "b_granted should be readable over MCP via grant: {mcp_bg}");
    let (is_err, mcp_bh) = mcp_call(&router, &sync_tok, "read_blob", json!({ "blob": format!("blobs/{b_hidden}") })).await;
    assert!(is_err, "b_hidden must be denied over MCP: {mcp_bh}");

    // Superuser over MCP ALSO gets `actor.is_agent == true` for reads:
    // without membership in `groups/team`, superuser bypass is disabled on MCP so `s1` is hidden,
    // and once added to `groups/team`, `s1` is readable with `internal_pin` redacted while `s2` remains denied!
    let (is_err, su_mcp_s1_before) = mcp_call(&router, &admin, "get_record", json!({ "path": "secrets/s1" })).await;
    assert!(is_err, "superuser over MCP must not bypass owner_and_grants: {su_mcp_s1_before}");
    let (st, _) = call(
        &router,
        "POST",
        "/v1/groups/team/members",
        Some(&admin),
        Some(json!({ "member": admin_principal })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (is_err, su_mcp_s1) = mcp_call(&router, &admin, "get_record", json!({ "path": "secrets/s1" })).await;
    assert!(!is_err, "{su_mcp_s1}");
    assert!(su_mcp_s1["record"].get("internal_pin").is_none(), "superuser over MCP must be redacted: {su_mcp_s1}");
    let (is_err, su_mcp_s2) = mcp_call(&router, &admin, "get_record", json!({ "path": "secrets/s2" })).await;
    assert!(is_err, "superuser over MCP must honor agent deny grant: {su_mcp_s2}");

    // delete_record over MCP returns pending Operation (done: false).
    let (is_err, mcp_del) = mcp_call(&router, &sync_tok, "delete_record", json!({ "path": "secrets/s1" })).await;
    assert!(!is_err, "{mcp_del}");
    assert_eq!(mcp_del["done"], false, "{mcp_del}");

    // 7. MCP `list_records` pagination: follow `next_page_token` via `page_token` across 3 pages (max_page_size = 2).
    let mut seen_ids = Vec::<String>::new();
    let mut page_token: Option<String> = None;
    let mut page_count = 0usize;
    loop {
        let mut args = json!({ "collection": "secrets", "max_page_size": 2 });
        if let Some(ref tok) = page_token {
            args["page_token"] = json!(tok);
        }
        let (is_err, page) = mcp_call(&router, &sync_tok, "list_records", args).await;
        assert!(!is_err, "MCP list_records page {page_count} failed: {page}");
        page_count += 1;
        let items = page["results"].as_array().unwrap();
        assert!(items.len() <= 2);
        for item in items {
            assert!(
                item.get("internal_pin").is_none(),
                "MCP paginated record must redact internal_pin: {item}"
            );
            let id = item["id"].as_str().unwrap().to_string();
            assert_ne!(id, "s2", "agent-denied s2 must never appear in MCP list_records");
            assert!(!seen_ids.contains(&id), "duplicate id {id} across pages");
            seen_ids.push(id);
        }
        match page["next_page_token"].as_str() {
            Some(next) if !next.is_empty() => page_token = Some(next.to_string()),
            _ => break,
        }
        assert!(page_count < 10, "pagination loop did not terminate");
    }
    assert_eq!(page_count, 3, "5 visible records with page_size=2 should take 3 pages");
    seen_ids.sort();
    assert_eq!(seen_ids, vec!["s1", "s3", "s4", "s5", "s6"]);

    // 8. Agent REST (`apps/ai-bot`) matches MCP identically across records, search, links, blobs, SSE, and proposals!
    let (st, s1_ag) = call(&router, "GET", "/v1/secrets/s1", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{s1_ag}");
    assert!(s1_ag.get("internal_pin").is_none(), "{s1_ag}");

    let (st, _) = call(&router, "GET", "/v1/secrets/s2", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, search_ag) = call(&router, "GET", "/v1/search?q=9999", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{search_ag}");
    assert_eq!(search_ag["results"].as_array().unwrap().len(), 0);

    let (st, links_ag) = call(
        &router,
        "GET",
        "/v1/links?path=secrets/s1",
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{links_ag}");
    assert_eq!(links_ag["results"].as_array().unwrap().len(), 0);

    let (st, blobs_ag) = call(&router, "GET", "/v1/blobs", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{blobs_ag}");
    let ag_blob_ids: Vec<&str> = blobs_ag["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    assert!(ag_blob_ids.contains(&b_team.as_str()), "{ag_blob_ids:?}");
    assert!(ag_blob_ids.contains(&b_granted.as_str()), "{ag_blob_ids:?}");
    assert!(!ag_blob_ids.contains(&b_hidden.as_str()), "{ag_blob_ids:?}");

    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/blobs/{b_hidden}"),
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, del_ag) = call(&router, "DELETE", "/v1/secrets/s1", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{del_ag}");
    assert_eq!(del_ag["done"], false);

    // Realtime SSE for `apps/ai-bot`: hides updates to `s2` and redacts `internal_pin` on `s1`.
    let sse_req = Request::builder()
        .method("GET")
        .uri("/v1/changes:stream?collections=secrets")
        .header("authorization", format!("Bearer {agent_tok}"))
        .body(Body::empty())
        .unwrap();
    let sse_resp = router.clone().oneshot(sse_req).await.unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse_body = sse_resp.into_body();
    let (ev, _, _) = next_sse_frame(&mut sse_body).await.expect("ready");
    assert_eq!(ev, "ready");

    // Mutate `s2` (hidden) then `s1` (visible): agent SSE must only emit `s1` with `internal_pin` redacted.
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/secrets/s2",
        Some(&admin),
        Some(json!({ "title": "Hidden Beta v2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/secrets/s1",
        Some(&admin),
        Some(json!({ "title": "Visible Alpha v2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, _, data) = next_sse_frame(&mut sse_body).await.expect("s1 upsert");
    assert_eq!(ev, "upsert");
    assert_eq!(data["path"], "secrets/s1", "SSE must skip denied s2: {data}");
    assert_eq!(data["record"]["title"], "Visible Alpha v2");
    assert!(
        data["record"].get("internal_pin").is_none(),
        "SSE must redact internal_pin for agent: {data}"
    );
}

#[tokio::test]
async fn homestead_recheck_on_approval_enforces_mutate_reject_and_skip_default() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    let hub = Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-recheck-123".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-recheck-123",
            "homestead_name": "Recheck Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "orders",
            "type_name": "order",
            "id_prefix": "or",
            "fields": [
                { "name": "status", "kind": "string", "required": true },
                { "name": "approved_note", "kind": "string", "required": false }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/orders?id=ord1",
        Some(&admin),
        Some(json!({ "status": "draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Mock HTTP server hosting two hooks:
    //  - `/normal` (`recheck_on_approval: false`): returns `require_proposal` on normal call; must NEVER be called during approval.
    //  - `/recheck` (`recheck_on_approval: true`): configurable behavior when `approval_recheck == true`.
    let normal_calls = Arc::new(AtomicUsize::new(0));
    let recheck_calls = Arc::new(AtomicUsize::new(0));
    let recheck_mode = Arc::new(StdMutex::new("reject".to_string()));

    let normal_calls_srv = normal_calls.clone();
    let recheck_calls_srv = recheck_calls.clone();
    let recheck_mode_srv = recheck_mode.clone();

    let mock_app = axum::Router::new()
        .route(
            "/normal",
            axum::routing::post(move |body: axum::body::Bytes| {
                let normal_calls = normal_calls_srv.clone();
                async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    assert!(
                        !v["approval_recheck"].as_bool().unwrap_or(false),
                        "recheck_on_approval=false hook must not run on approval: {v}"
                    );
                    normal_calls.fetch_add(1, Ordering::SeqCst);
                    axum::Json(json!({
                        "decision": "require_proposal",
                        "reason": "Order status update requires human approval"
                    }))
                }
            }),
        )
        .route(
            "/recheck",
            axum::routing::post(move |body: axum::body::Bytes| {
                let recheck_calls = recheck_calls_srv.clone();
                let recheck_mode = recheck_mode_srv.clone();
                async move {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    let is_recheck = v["approval_recheck"].as_bool().unwrap_or(false);
                    if !is_recheck {
                        return axum::Json(json!({ "decision": "allow" }));
                    }
                    recheck_calls.fetch_add(1, Ordering::SeqCst);
                    let mode = recheck_mode.lock().unwrap().clone();
                    match mode.as_str() {
                        "reject" => axum::Json(json!({
                            "decision": "reject",
                            "status": 422,
                            "detail": "Inventory exhausted before approval"
                        })),
                        "require_proposal" => axum::Json(json!({
                            "decision": "require_proposal",
                            "reason": "recursive proposal attempt"
                        })),
                        "mutate" => axum::Json(json!({
                            "decision": "mutate",
                            "patch": { "approved_note": "rechecked-ok" }
                        })),
                        _ => axum::Json(json!({ "decision": "allow" })),
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mock_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    // Register both `before_update` hooks.
    let (st, h1) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "h-normal",
            "collection": "orders",
            "event": "before_update",
            "priority": 10,
            "transport": "http",
            "http_url": format!("http://{addr}/normal"),
            "timeout_ms": 5000,
            "can_require_proposal": true,
            "recheck_on_approval": false
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h1}");

    let (st, h2) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "h-recheck",
            "collection": "orders",
            "event": "before_update",
            "priority": 20,
            "transport": "http",
            "http_url": format!("http://{addr}/recheck"),
            "timeout_ms": 5000,
            "can_require_proposal": true,
            "recheck_on_approval": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h2}");

    // Create an agent to trigger the update -> h-normal requires a proposal (202 Accepted).
    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=order-agent",
        Some(&admin),
        Some(json!({
            "display_name": "Order Agent",
            "client_kind": "agent",
            "scopes": ["orders:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ag_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/order-agent:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ag_tok = ag_tok_res["token"].as_str().unwrap().to_string();

    let (st, op) = call(
        &router,
        "PATCH",
        "/v1/orders/ord1",
        Some(&ag_tok),
        Some(json!({ "status": "approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    let prop_id = op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap()
        .to_string();

    // Case 1: `h-recheck` returns `reject` -> approval returns 422, proposal stays `pending`, `h-normal` NOT re-called.
    *recheck_mode.lock().unwrap() = "reject".to_string();
    let (st, rej_resp) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{rej_resp}");
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    assert_eq!(recheck_calls.load(Ordering::SeqCst), 1);
    let (st, prop_still_pending) = call(
        &router,
        "GET",
        &format!("/v1/proposals/{prop_id}"),
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prop_still_pending["status"], "pending");

    // Case 2: `h-recheck` returns `require_proposal` -> approval rejects with 422 (no recursive proposal).
    *recheck_mode.lock().unwrap() = "require_proposal".to_string();
    let (st, rec_resp) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{rec_resp}");
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    assert_eq!(recheck_calls.load(Ordering::SeqCst), 2);

    // Case 3: `h-recheck` returns `mutate` -> approval succeeds, mutation is applied, `edited_by_approver` stays false!
    *recheck_mode.lock().unwrap() = "mutate".to_string();
    let (st, ok_resp) = call(
        &router,
        "POST",
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin),
        Some(json!({ "note": "Looks good" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_resp}");
    assert_eq!(ok_resp["proposal"]["status"], "approved");
    assert_eq!(ok_resp["proposal"]["edited_by_approver"], false);
    assert_eq!(normal_calls.load(Ordering::SeqCst), 1);
    assert_eq!(recheck_calls.load(Ordering::SeqCst), 3);

    let (st, ord_after) = call(&router, "GET", "/v1/orders/ord1", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{ord_after}");
    assert_eq!(ord_after["status"], "approved");
    assert_eq!(ord_after["approved_note"], "rechecked-ok");

    mock_handle.abort();
}

#[tokio::test]
async fn nested_collections_aep_full_stack_crud_cascade_wildcards_grants_cel_mcp_and_openapi() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("nested-boot-1".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());

    // Bootstrap superuser + create two regular users (Alice & Bob)
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "nested-boot-1",
            "email": "admin@example.com",
            "password": "strong-password-123",
            "display_name": "Admin"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let admin = boot["token"].as_str().unwrap().to_string();

    let (st, alice_res) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({
            "email": "alice@example.com",
            "password": "alice-password-123",
            "display_name": "Alice"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{alice_res}");
    let alice_tok = alice_res["token"].as_str().unwrap().to_string();
    let alice_id = alice_res["user"]["id"].as_str().unwrap().to_string();
    let alice_path = format!("users/{alice_id}");

    let (st, bob_res) = call(
        &router,
        "POST",
        "/v1/auth:signUp",
        None,
        Some(json!({
            "email": "bob@example.com",
            "password": "bob-password-123",
            "display_name": "Bob"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bob_res}");
    let bob_tok = bob_res["token"].as_str().unwrap().to_string();
    let bob_id = bob_res["user"]["id"].as_str().unwrap().to_string();
    let bob_path = format!("users/{bob_id}");

    // 1. Register nested collections: kebab-case depth 2 & 3, built-in `users` parent, and duplicate leaf segments.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "projects",
            "type_name": "project",
            "fields": [{ "name": "name", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, wi_type) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "projects/work-items",
            "parent": "projects",
            "type_name": "work-item",
            "fields": [{ "name": "title", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wi_type}");
    assert_eq!(wi_type["name"], "projects/work-items");
    assert_eq!(wi_type["parent"], "projects");

    let (st, st_type) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "projects/work-items/sub-tasks",
            "parent": "projects/work-items",
            "type_name": "sub-task",
            "fields": [{ "name": "label", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{st_type}");

    // Built-in `users` as parent + reserved segment checks
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "users/notes",
            "parent": "users",
            "fields": [{ "name": "body", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for reserved in ["users/devices", "users/passkeys"] {
        let (st, _) = call(
            &router,
            "POST",
            "/v1/types",
            Some(&admin),
            Some(json!({
                "name": reserved,
                "parent": "users",
                "fields": [{ "name": "x", "kind": "string", "required": false }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{reserved} should be reserved");
    }

    // Duplicate leaf segment `comments` under two distinct parents
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "posts",
            "fields": [{ "name": "title", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for coll in ["projects/comments", "posts/comments"] {
        let parent = coll.split('/').next().unwrap();
        let (st, r) = call(
            &router,
            "POST",
            "/v1/types",
            Some(&admin),
            Some(json!({
                "name": coll,
                "parent": parent,
                "fields": [{ "name": "text", "kind": "string", "required": true }]
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{r}");
    }

    // GET & PATCH multi-segment `/v1/types/{*name}`; immutable parent rejected
    let (st, fetched_type) = call(&router, "GET", "/v1/types/projects/work-items", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{fetched_type}");
    assert_eq!(fetched_type["parent"], "projects");

    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/types/projects/work-items",
        Some(&admin),
        Some(json!({ "parent": "posts", "description": "bad reparent" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "parent must be immutable after creation");

    let (st, _) = call(&router, "DELETE", "/v1/types/projects", Some(&admin), None).await;
    assert!(
        st == StatusCode::CONFLICT || st == StatusCode::PRECONDITION_FAILED,
        "cannot delete parent collection while child collections exist: got {st}"
    );

    // 2. Nested CRUD, same local ID under distinct parents, owner inheritance, output-only `parent`, revisions, grants, links
    let (st, pr1) = call(
        &router,
        "POST",
        "/v1/projects?id=pr1",
        Some(&alice_tok),
        Some(json!({ "name": "Alpha", "owner": alice_path })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pr1}");
    assert_eq!(pr1["path"], "projects/pr1");
    assert!(pr1.get("parent").is_none(), "top-level record must omit parent");

    let (st, pr2) = call(
        &router,
        "POST",
        "/v1/projects?id=pr2",
        Some(&alice_tok),
        Some(json!({ "name": "Beta", "owner": alice_path })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{pr2}");

    // Same local ID `wi1` under both `projects/pr1` and `projects/pr2`
    let (st, wi1_a) = call(
        &router,
        "POST",
        "/v1/projects/pr1/work-items?id=wi1",
        Some(&alice_tok),
        Some(json!({ "title": "Alpha Item 1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wi1_a}");
    assert_eq!(wi1_a["path"], "projects/pr1/work-items/wi1");
    assert_eq!(wi1_a["parent"], "projects/pr1");
    assert_eq!(wi1_a["owner"], alice_path);

    let (st, wi1_b) = call(
        &router,
        "POST",
        "/v1/projects/pr2/work-items?id=wi1",
        Some(&alice_tok),
        Some(json!({ "title": "Beta Item 1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{wi1_b}");
    assert_eq!(wi1_b["path"], "projects/pr2/work-items/wi1");
    assert_eq!(wi1_b["parent"], "projects/pr2");

    // Depth-3 record under `projects/pr1/work-items/wi1/sub-tasks`
    let (st, st1) = call(
        &router,
        "POST",
        "/v1/projects/pr1/work-items/wi1/sub-tasks?id=st1",
        Some(&alice_tok),
        Some(json!({ "label": "Deep Subtask" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{st1}");
    assert_eq!(st1["path"], "projects/pr1/work-items/wi1/sub-tasks/st1");
    assert_eq!(st1["parent"], "projects/pr1/work-items/wi1");

    // Missing parent -> 404
    let (st, _) = call(
        &router,
        "POST",
        "/v1/projects/does-not-exist/work-items",
        Some(&alice_tok),
        Some(json!({ "title": "Orphan" })),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Built-in `users` parent: Alice creates under `users/{alice_id}/notes`; Bob cannot see it
    let (st, unote) = call(
        &router,
        "POST",
        &format!("/v1/users/{alice_id}/notes?id=n1"),
        Some(&alice_tok),
        Some(json!({ "body": "Personal note" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{unote}");
    assert_eq!(unote["path"], format!("users/{alice_id}/notes/n1"));
    assert_eq!(unote["parent"], alice_path);
    let (st, _) = call(
        &router,
        "GET",
        &format!("/v1/users/{alice_id}/notes/n1"),
        Some(&bob_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // PATCH, revisions, and cross-record links on nested paths
    let (st, _) = call(
        &router,
        "PATCH",
        "/v1/projects/pr1/work-items/wi1",
        Some(&alice_tok),
        Some(json!({ "title": "Alpha Item 1 Updated" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, revs) = call(
        &router,
        "GET",
        "/v1/projects/pr1/work-items/wi1/revisions",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{revs}");
    assert_eq!(revs["results"].as_array().unwrap().len(), 2);

    let (st, link) = call(
        &router,
        "POST",
        "/v1/links",
        Some(&alice_tok),
        Some(json!({
            "from_path": "projects/pr1/work-items/wi1/sub-tasks/st1",
            "relation": "relates_to",
            "to_path": "projects/pr2/work-items/wi1"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{link}");

    // 3. AEP-159 wildcard listing & AEP-231 wildcard :batchGet with expand=parent
    let (st, all_wi) = call(
        &router,
        "GET",
        "/v1/projects/-/work-items",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{all_wi}");
    assert_eq!(all_wi["results"].as_array().unwrap().len(), 2);

    let (st, all_st) = call(
        &router,
        "GET",
        "/v1/projects/-/work-items/-/sub-tasks",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{all_st}");
    assert_eq!(all_st["results"].as_array().unwrap().len(), 1);

    let (st, batch) = call(
        &router,
        "POST",
        "/v1/projects/-/work-items:batchGet",
        Some(&alice_tok),
        Some(json!({
            "paths": ["projects/pr1/work-items/wi1", "projects/pr2/work-items/wi1"],
            "expand": "parent"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{batch}");
    assert_eq!(batch["results"].as_array().unwrap().len(), 2);
    assert_eq!(batch["included"]["projects/pr1"]["name"], "Alpha");
    assert_eq!(batch["included"]["projects/pr2"]["name"], "Beta");

    // 4. Cascading grants (cascade unless overwritten) + parent-scoped subcollection grant + app scopes
    // Bob initially sees nothing in Alpha or Beta.
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1/sub-tasks/st1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Grant Bob allow read on projects/pr1 -> cascades to wi1 and st1!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&alice_tok),
        Some(json!({
            "subject": bob_path,
            "resource": "projects/pr1",
            "verbs": ["read"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1/sub-tasks/st1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::OK);

    // Overwrite at middle tier: deny Bob on wi1 -> hides wi1 and st1!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&alice_tok),
        Some(json!({
            "subject": bob_path,
            "resource": "projects/pr1/work-items/wi1",
            "verbs": ["read"],
            "effect": "deny"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1/sub-tasks/st1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Overwrite at leaf tier: allow Bob on st1 -> st1 visible again!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&alice_tok),
        Some(json!({
            "subject": bob_path,
            "resource": "projects/pr1/work-items/wi1/sub-tasks/st1",
            "verbs": ["read"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1/sub-tasks/st1", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::OK);

    // Parent-scoped subcollection grant on `projects/pr2/work-items` lets Bob list/read pr2's work-items without reading pr2 itself
    let (st, _) = call(
        &router,
        "POST",
        "/v1/grants",
        Some(&alice_tok),
        Some(json!({
            "subject": bob_path,
            "resource": "projects/pr2/work-items",
            "verbs": ["read"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(&router, "GET", "/v1/projects/pr2", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, bob_pr2_wi) = call(&router, "GET", "/v1/projects/pr2/work-items", Some(&bob_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{bob_pr2_wi}");
    assert_eq!(bob_pr2_wi["results"].as_array().unwrap().len(), 1);

    // Least-privilege scopes: `projects:read` cannot read child `projects/work-items`; `projects/*:read` can!
    let (st, narrow_tok_res) = call(
        &router,
        "POST",
        "/v1/tokens:attenuate",
        Some(&alice_tok),
        Some(json!({ "scopes": ["projects:read"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{narrow_tok_res}");
    let narrow_tok = narrow_tok_res["token"].as_str().unwrap().to_string();
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1", Some(&narrow_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, subtree_tok_res) = call(
        &router,
        "POST",
        "/v1/tokens:attenuate",
        Some(&alice_tok),
        Some(json!({ "scopes": ["projects/*:read"] })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{subtree_tok_res}");
    let subtree_tok = subtree_tok_res["token"].as_str().unwrap().to_string();
    let (st, _) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1", Some(&subtree_tok), None).await;
    assert_eq!(st, StatusCode::OK);

    // 5. AEP-135 cascading delete (`409` without force, recursive with `force=true`) & top-down `:undelete`
    let (st, _) = call(&router, "DELETE", "/v1/projects/pr1", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::CONFLICT, "deleting parent with live children must return 409");

    let (st, _) = call(&router, "DELETE", "/v1/projects/pr1?force=true", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let (st, st1_del) = call(&router, "GET", "/v1/projects/pr1/work-items/wi1/sub-tasks/st1", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{st1_del}");
    assert!(st1_del["delete_time"].is_string(), "descendant must be soft-deleted: {st1_del}");
    let (st, live_st) = call(&router, "GET", "/v1/projects/-/work-items/-/sub-tasks", Some(&alice_tok), None).await;
    assert_eq!(st, StatusCode::OK, "{live_st}");
    assert_eq!(live_st["results"].as_array().unwrap().len(), 0);

    // Child undelete while parent is deleted must fail (412)
    let (st, _) = call(
        &router,
        "POST",
        "/v1/projects/pr1/work-items/wi1:undelete",
        Some(&alice_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);

    // Top-down undelete succeeds
    for path in [
        "/v1/projects/pr1:undelete",
        "/v1/projects/pr1/work-items/wi1:undelete",
        "/v1/projects/pr1/work-items/wi1/sub-tasks/st1:undelete",
    ] {
        let (st, r) = call(&router, "POST", path, Some(&alice_tok), Some(json!({}))).await;
        assert_eq!(st, StatusCode::OK, "{path}: {r}");
    }

    // 6. OpenAPI 3.1 & TypeScript codegen reflect nested collections
    let (st, oapi) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        oapi["paths"].get("/v1/projects/{project_id}/work-items").is_some(),
        "OpenAPI should include nested work-items path"
    );
    let del_params = oapi["paths"]["/v1/projects/{id}"]["delete"]["parameters"]
        .as_array()
        .unwrap();
    assert!(
        del_params.iter().any(|p| p["name"] == "force"),
        "OpenAPI DELETE on parent collection should include force query param"
    );
    let wi_schema = &oapi["components"]["schemas"]["WorkItem"];
    assert_eq!(wi_schema["x-aep-resource"]["parents"][0], "homestead.local/project");

    let ts_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/types:typescript")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ts_resp.status(), StatusCode::OK);
    let ts_text = String::from_utf8(ts_resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(
        ts_text.contains("`${ProjectPath}/work-items/${string}`"),
        "TS codegen missing recursive path alias:\n{ts_text}"
    );
    assert!(
        ts_text.contains("\"projects/work-items\""),
        "TS codegen missing quoted nested collection map key:\n{ts_text}"
    );

    // 7. SSE `/v1/changes:stream?parent=projects/pr1` filters by parent prefix
    let sse_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/changes:stream?parent=projects/pr1")
                .header("authorization", format!("Bearer {alice_tok}"))
                .header("accept", "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse = SseReader::new(sse_resp.into_body());
    let (ev, _, _) = sse.next_frame(2000).await.expect("ready frame");
    assert_eq!(ev, "ready");

    // Write under pr2 (should be filtered out) then under pr1 (should arrive)
    let (st, _) = call(
        &router,
        "POST",
        "/v1/projects/pr2/work-items?id=wi2",
        Some(&alice_tok),
        Some(json!({ "title": "Beta 2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call(
        &router,
        "POST",
        "/v1/projects/pr1/work-items?id=wi2",
        Some(&alice_tok),
        Some(json!({ "title": "Alpha 2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (ev, _, payload) = sse.next_frame(2000).await.expect("pr1 change frame");
    assert_eq!(ev, "upsert");
    assert_eq!(payload["path"], "projects/pr1/work-items/wi2");
    assert_eq!(payload["parent"], "projects/pr1");
    drop(sse);

    // 8. MCP tools (`create_record`, `list_records`, `delete_record` with `parent` & `force`) and `resources/read`
    let (st, _, mcp_create) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "create_record",
                "arguments": {
                    "collection": "projects/work-items",
                    "parent": "projects/pr1",
                    "id": "wi-mcp",
                    "body": { "title": "Created via MCP" }
                }
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_create}");
    assert_eq!(mcp_create["result"]["isError"], false, "{mcp_create}");

    let (st, _, mcp_list) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "list_records",
                "arguments": {
                    "collection": "projects/work-items",
                    "parent": "projects/pr1"
                }
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_list}");
    let list_json: Value =
        serde_json::from_str(mcp_list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        list_json["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["path"] == "projects/pr1/work-items/wi-mcp"),
        "MCP list_records should return nested record: {list_json}"
    );

    let (st, _, mcp_read) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "resources/read",
            "params": { "uri": "homestead://records/projects/pr1/work-items/wi-mcp" }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_read}");
    let rec_json: Value =
        serde_json::from_str(mcp_read["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(rec_json["title"], "Created via MCP");
    assert_eq!(rec_json["parent"], "projects/pr1");

    let (st, _, mcp_del) = mcp_post_with_session(
        &router,
        &admin,
        None,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "delete_record",
                "arguments": {
                    "path": "projects/pr1",
                    "force": true
                }
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_del}");
    assert_eq!(mcp_del["result"]["isError"], false, "{mcp_del}");
}

#[tokio::test]
async fn unified_hybrid_filtered_search_mcp_and_reindex_work_end_to_end() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("123456".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    // Enable deterministic local stub embeddings (zero network I/O) to test full hybrid RRF,
    // chunking, system-authority indexing, redaction exclusion, and reindex end-to-end.
    hub.set_sandbox_ai_mode(homestead_server::ai::SandboxAiMode::Stub);
    let router = homestead_server::router_shared(std::sync::Arc::clone(&hub));

    // Bootstrap superuser Alex.
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "123456",
            "homestead_name": "Search Lab",
            "email": "alex@example.com",
            "password": "correct horse battery staple",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let admin = boot["token"].as_str().unwrap().to_string();
    let admin_principal = boot["superuser"]["path"].as_str().unwrap().to_string();

    // Create a regular user Sam.
    let (st, sam_u) = call(
        &router,
        "POST",
        "/v1/users?id=sam",
        Some(&admin),
        Some(json!({ "display_name": "Sam", "email": "sam@example.com" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sam_u}");
    let sam = hub.store.start_session("users/sam", None).unwrap().token;

    // Register two custom context collections using non-hardcoded field names (`content`, `rationale`),
    // a `searchable: false` field, and a field-redacted `secret_pin`.
    for spec in [
        json!({
            "name": "memories",
            "type_name": "memory",
            "fields": [
                {"name": "content", "kind": "string", "required": true},
                {"name": "project", "kind": "string"},
                {"name": "status", "kind": "string"},
                {"name": "noisy_code", "kind": "string", "searchable": false},
                {"name": "secret_pin", "kind": "string"}
            ],
            "policy": {
                "default_posture": "owner_and_grants",
                "fields": {
                    "secret_pin": { "read": "in_group(actor, \"groups/admins\")" }
                }
            }
        }),
        json!({
            "name": "decisions",
            "type_name": "decision",
            "fields": [
                {"name": "headline", "kind": "string", "required": true},
                {"name": "rationale", "kind": "string"},
                {"name": "project", "kind": "string"}
            ],
            "policy": { "default_posture": "owner_and_grants" }
        }),
    ] {
        let (st, resp) = call(&router, "POST", "/v1/types", Some(&admin), Some(spec)).await;
        assert_eq!(st, StatusCode::OK, "{resp}");
    }

    // Create an agent app and issue a token with memories/decisions read+write and NO `ai:use` scope.
    let (st, ag) = call(
        &router,
        "POST",
        "/v1/apps?id=ctx-agent",
        Some(&admin),
        Some(json!({
            "display_name": "Context Agent",
            "client_kind": "agent",
            "scopes": ["memories:write", "decisions:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ag}");
    let (st, ag_tok) = call(
        &router,
        "POST",
        "/v1/apps/ctx-agent:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ag_tok}");
    let agent_tok = ag_tok["token"].as_str().unwrap().to_string();

    // Agent writes a memory owned by itself (without `ai:use` scope) — system indexer MUST still embed it!
    let long_tail = format!(
        "{}\n\nDeep paragraph at the end discussing quantum entanglement checkpoints.",
        "Background operational log line explaining standard database maintenance. ".repeat(60)
    );
    let (st, m1) = call(
        &router,
        "POST",
        "/v1/memories?id=m1",
        Some(&agent_tok),
        Some(json!({
            "owner": "apps/ctx-agent",
            "content": long_tail,
            "project": "homestead",
            "status": "active",
            "noisy_code": "unsearchable_9991",
            "secret_pin": "redacted_pin_7721"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{m1}");

    // Verify chunked binary embeddings were created for `memories/m1` (>1 chunk) without `ai:use`.
    let (st, reindex_noop) = call(
        &router,
        "POST",
        "/v1/search:reindex",
        Some(&admin),
        Some(json!({ "collection": "memories" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reindex_noop}");
    assert_eq!(reindex_noop["fts_indexed"], 1);
    assert_eq!(
        reindex_noop["embeddings_skipped"], 1,
        "text_hash dedup should skip unchanged record: {reindex_noop}"
    );
    assert_eq!(reindex_noop["model_id"], "sandbox_stub");

    // Agent cannot call `/v1/search:reindex`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/search:reindex",
        Some(&agent_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Alex creates a private decision + grants Sam read access to test grant-aware semantic search.
    let (st, d1) = call(
        &router,
        "POST",
        "/v1/decisions?id=d1",
        Some(&admin),
        Some(json!({
            "owner": admin_principal,
            "headline": "Adopt unified SQLite FTS5 and hybrid search",
            "rationale": "Eliminates duplicate virtual tables and supports auth_v2 migration",
            "project": "homestead"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d1}");

    let (st, d2) = call(
        &router,
        "POST",
        "/v1/decisions?id=d2",
        Some(&admin),
        Some(json!({
            "owner": admin_principal,
            "headline": "Adopt separate billing ledger",
            "rationale": "Different project decision",
            "project": "billing"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d2}");

    // Grant Sam read access on `decisions/d1` and `memories/m1`.
    for res_path in ["decisions/d1", "memories/m1"] {
        let (st, g) = call(
            &router,
            "POST",
            "/v1/grants",
            Some(&admin),
            Some(json!({
                "subject": "users/sam",
                "resource": res_path,
                "verbs": ["read"],
                "effect": "allow"
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{g}");
    }

    // 1. Natural-language query with stop words + partial terms hits via relaxed OR + hybrid RRF!
    let (st, nl_resp) = call(
        &router,
        "GET",
        "/v1/search?q=what+did+we+decide+about+auth_v2+migration+yesterday&collection=decisions&filter=project+%3D%3D+%22homestead%22&mode=hybrid&fields=headline,project",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{nl_resp}");
    assert_eq!(nl_resp["mode_used"], "hybrid");
    let nl_hits = nl_resp["results"].as_array().unwrap();
    assert_eq!(nl_hits.len(), 1, "expected Sam's granted decision: {nl_resp}");
    assert_eq!(nl_hits[0]["path"], "decisions/d1");
    assert_eq!(nl_hits[0]["fields"]["project"], "homestead");
    assert!(nl_hits[0]["score"].as_f64().unwrap() > 0.0);

    // 2. Semantic search matches text in a later chunk of `memories/m1` via grant!
    let (st, sem_resp) = call(
        &router,
        "GET",
        "/v1/search?q=quantum+entanglement+checkpoints&collection=memories&mode=semantic",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sem_resp}");
    assert_eq!(sem_resp["mode_used"], "semantic");
    let sem_hits = sem_resp["results"].as_array().unwrap();
    assert_eq!(sem_hits.len(), 1, "chunked semantic hit via grant: {sem_resp}");
    assert_eq!(sem_hits[0]["path"], "memories/m1");
    assert_eq!(sem_hits[0]["match_source"], "semantic");

    // 3. Semantic redaction side-channel closure: `secret_pin` is NOT in embeddings,
    //    and filtering on `secret_pin` for Sam returns 403!
    let (st, leak_sem) = call(
        &router,
        "GET",
        "/v1/search?q=redacted_pin_7721&collection=memories&mode=semantic",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{leak_sem}");
    assert!(
        leak_sem["results"].as_array().unwrap().is_empty(),
        "redacted field must never match via semantic search: {leak_sem}"
    );
    let (st, leak_filter) = call(
        &router,
        "GET",
        "/v1/search?q=checkpoints&collection=memories&filter=secret_pin+%3D%3D+%22redacted_pin_7721%22",
        Some(&sam),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{leak_filter}");

    // 4. Collection list endpoint supports `?search=` + `?filter=` + `?search_mode=hybrid` together!
    let (st, list_hyb) = call(
        &router,
        "GET",
        "/v1/decisions?search=auth_v2+migration&filter=project+%3D%3D+%22homestead%22&search_mode=hybrid",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{list_hyb}");
    assert_eq!(list_hyb["results"].as_array().unwrap().len(), 1);
    assert_eq!(list_hyb["results"][0]["id"], "d1");

    // 5. MCP `search_records` runs hybrid + filtered + field-projected search and returns `mode_used`,
    //    and MCP `list_records` supports `search`, `search_mode`, and `fields` projection!
    let (st, mcp_search) = call(
        &router,
        "POST",
        "/mcp",
        Some(&agent_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "search_records",
                "arguments": {
                    "query": "quantum entanglement checkpoints",
                    "collection": "memories,decisions",
                    "filter": "project == \"homestead\"",
                    "mode": "hybrid",
                    "fields": ["project", "status"],
                    "recency_boost": true
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_search}");
    assert_eq!(mcp_search["result"]["isError"], false, "{mcp_search}");
    let mcp_payload: Value =
        serde_json::from_str(mcp_search["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(mcp_payload["mode_used"], "hybrid");
    assert_eq!(mcp_payload["results"][0]["path"], "memories/m1");
    assert_eq!(mcp_payload["results"][0]["fields"]["project"], "homestead");
    assert_eq!(mcp_payload["results"][0]["fields"]["status"], "active");

    let (st, mcp_list) = call(
        &router,
        "POST",
        "/mcp",
        Some(&agent_tok),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "list_records",
                "arguments": {
                    "collection": "memories",
                    "search": "quantum checkpoints",
                    "search_mode": "hybrid",
                    "fields": ["project", "status"]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_list}");
    assert_eq!(mcp_list["result"]["isError"], false, "{mcp_list}");
    let list_payload: Value =
        serde_json::from_str(mcp_list["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(list_payload["results"].as_array().unwrap().len(), 1);
    assert_eq!(list_payload["results"][0]["project"], "homestead");
    assert!(
        list_payload["results"][0].get("content").is_none(),
        "fields projection should omit unrequested heavy content field: {list_payload}"
    );
}

#[tokio::test]
async fn nested_collection_hooks_and_richer_sql_filters_end_to_end() {
    use std::sync::Arc;

    let store = Store::open_in_memory().unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8080".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());
    let (st, boot) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "email": "nested-hooks@example.com",
            "password": "operator-password-123",
            "display_name": "Operator"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{boot}");
    let admin = boot["token"].as_str().unwrap().to_string();

    // 1. Register nested collections: `gift-cards` -> `gift-cards/transactions`, and `users/notes`.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "gift-cards",
            "type_name": "gift-card",
            "fields": [
                { "name": "code", "kind": "string", "required": true },
                { "name": "balance_cents", "kind": "number", "required": true }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "transactions",
            "parent": "gift-cards",
            "type_name": "gift-card-transaction",
            "fields": [
                { "name": "kind", "kind": "string", "required": true },
                { "name": "amount_cents", "kind": "number", "required": true },
                { "name": "memo", "kind": "string" },
                { "name": "tags", "kind": "array", "of": { "kind": "string" } },
                { "name": "normalized_by", "kind": "string" },
                { "name": "meta", "kind": "object", "fields": [
                    { "name": "merchant", "kind": "string" },
                    { "name": "receipt_no", "kind": "string" }
                ]},
                { "name": "internal_pin", "kind": "string" }
            ],
            "policy": {
                "default_posture": "authenticated_read",
                "fields": {
                    "internal_pin": {
                        "read": "actor.is_superuser",
                        "write": "actor.is_superuser"
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "notes",
            "parent": "users",
            "type_name": "user-note",
            "fields": [
                { "name": "body", "kind": "string", "required": true }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Register Pull Worker + nested hooks on `gift-cards/transactions` and `users/notes`.
    let (st, worker_res) = call(
        &router,
        "POST",
        "/v1/workers",
        Some(&admin),
        Some(json!({ "id": "ledger-worker", "display_name": "Ledger Worker" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{worker_res}");
    let worker_tok = worker_res["token"].as_str().unwrap().to_string();

    let (st, h_before_create) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "gc-tx-before-create",
            "collection": "gift-cards/transactions",
            "event": "before_create",
            "transport": "pull",
            "worker_id": "ledger-worker",
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_before_create}");
    assert_eq!(h_before_create["collection"], "gift-cards/transactions");

    let (st, h_before_update) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "gc-tx-before-update",
            "collection": "gift-cards/transactions",
            "event": "before_update",
            "transport": "pull",
            "worker_id": "ledger-worker",
            "timeout_ms": 5000
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_before_update}");

    let (st, h_after_create) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "gc-tx-after-create",
            "collection": "gift-cards/transactions",
            "event": "after_create",
            "transport": "pull",
            "worker_id": "ledger-worker"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_after_create}");

    let (st, h_user_note) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "id": "user-notes-after",
            "collection": "users/notes",
            "event": "after_create",
            "transport": "pull",
            "worker_id": "ledger-worker"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{h_user_note}");
    assert_eq!(h_user_note["collection"], "users/notes");

    // Reserved nested hook paths are rejected with 400.
    let (st, _) = call(
        &router,
        "POST",
        "/v1/hooks",
        Some(&admin),
        Some(json!({
            "collection": "users/devices",
            "event": "after_create",
            "transport": "pull",
            "worker_id": "ledger-worker"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // GET /v1/hooks?collection=... and GET /v1/types/gift-cards/transactions expose nested hooks.
    let (st, listed_hooks) = call(
        &router,
        "GET",
        "/v1/hooks?collection=gift-cards%2Ftransactions",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{listed_hooks}");
    assert_eq!(listed_hooks["results"].as_array().unwrap().len(), 3);

    let (st, type_info) = call(
        &router,
        "GET",
        "/v1/types/gift-cards/transactions",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{type_info}");
    assert_eq!(type_info["hooks"].as_array().unwrap().len(), 3);

    // 3. Start Pull Worker capturing envelopes and mutating `before_create`.
    let seen_envelopes = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let stop_worker = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen_clone = Arc::clone(&seen_envelopes);
    let stop_clone = Arc::clone(&stop_worker);
    let worker_router = router.clone();
    let worker_tok_clone = worker_tok.clone();
    let worker_task = tokio::spawn(async move {
        while !stop_clone.load(std::sync::atomic::Ordering::SeqCst) {
            let (st, polled) = call(
                &worker_router,
                "POST",
                "/v1/workers/ledger-worker:poll",
                Some(&worker_tok_clone),
                Some(json!({ "wait_ms": 200, "max_items": 4 })),
            )
            .await;
            if st != StatusCode::OK {
                break;
            }
            for inv in polled["invocations"].as_array().cloned().unwrap_or_default() {
                seen_clone.lock().unwrap().push(inv.clone());
                let inv_id = inv["invocation_id"].as_str().unwrap();
                let lease_token = inv["lease_token"].as_str().unwrap();
                let kind = inv["kind"].as_str().unwrap();
                let complete_body = if kind == "before_create" {
                    let parent = inv["parent"].as_str().unwrap_or("none");
                    json!({
                        "lease_token": lease_token,
                        "decision": "mutate",
                        "patch": { "normalized_by": format!("hook:{parent}") }
                    })
                } else if kind == "before_update" {
                    json!({ "lease_token": lease_token, "decision": "allow" })
                } else {
                    json!({ "lease_token": lease_token, "status": "ok" })
                };
                let (cst, _) = call(
                    &worker_router,
                    "POST",
                    &format!("/v1/invocations/{inv_id}:complete"),
                    Some(&worker_tok_clone),
                    Some(complete_body),
                )
                .await;
                assert_eq!(cst, StatusCode::OK);
            }
        }
    });

    // Wait briefly so worker registers its active poller.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    // 4. Create parent gift card and nested transactions (verifying before_create & after_create fire!).
    let (st, gc) = call(
        &router,
        "POST",
        "/v1/gift-cards?id=gc1",
        Some(&admin),
        Some(json!({ "code": "GC-001", "balance_cents": 5000 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gc}");

    let (st, tx1) = call(
        &router,
        "POST",
        "/v1/gift-cards/gc1/transactions?id=tx1",
        Some(&admin),
        Some(json!({
            "kind": "debit",
            "amount_cents": 450,
            "memo": "Blue Bottle Coffee",
            "tags": ["coffee", "morning"],
            "meta": { "merchant": "Blue Bottle", "receipt_no": "R-100" },
            "internal_pin": "9942-SECRET"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tx1}");
    assert_eq!(tx1["normalized_by"], "hook:gift-cards/gc1");

    let (st, tx2) = call(
        &router,
        "POST",
        "/v1/gift-cards/gc1/transactions?id=tx2",
        Some(&admin),
        Some(json!({
            "kind": "refund",
            "amount_cents": 200,
            "memo": "Refunded latte",
            "tags": ["coffee", "refund"],
            "meta": { "merchant": "Blue Bottle" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tx2}");

    let (st, tx3) = call(
        &router,
        "POST",
        "/v1/gift-cards/gc1/transactions?id=tx3",
        Some(&admin),
        Some(json!({
            "kind": "credit",
            "amount_cents": 2500,
            "memo": "Birthday reload",
            "tags": ["gift"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tx3}");

    // Update tx1 so `before_update` runs on the nested collection and receives `path` + `parent`.
    let (st, tx1_upd) = call(
        &router,
        "PATCH",
        "/v1/gift-cards/gc1/transactions/tx1",
        Some(&admin),
        Some(json!({ "memo": "Blue Bottle Coffee - SF" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{tx1_upd}");

    // Create a user + nested `users/notes` record to verify `users/notes` hook fires too.
    let (st, user_res) = call(
        &router,
        "POST",
        "/v1/users?id=u1",
        Some(&admin),
        Some(json!({ "display_name": "Alice" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{user_res}");
    let (st, note_res) = call(
        &router,
        "POST",
        "/v1/users/u1/notes?id=n1",
        Some(&admin),
        Some(json!({ "body": "Remember gift card" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{note_res}");

    // Wait for async after_create deliveries (3 tx + 1 user note) + 3 before_create + 1 before_update = 8 total.
    let mut got_all = false;
    for _ in 0..40 {
        if seen_envelopes.lock().unwrap().len() >= 8 {
            got_all = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    stop_worker.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = worker_task.await;
    assert!(got_all, "expected 8 hook envelopes, got {:?}", seen_envelopes.lock().unwrap());

    {
        let envs = seen_envelopes.lock().unwrap();
        let before_upd = envs
            .iter()
            .find(|e| e["kind"] == "before_update")
            .expect("before_update envelope");
        assert_eq!(before_upd["collection"], "gift-cards/transactions");
        assert_eq!(before_upd["parent"], "gift-cards/gc1");
        assert_eq!(before_upd["path"], "gift-cards/gc1/transactions/tx1");

        let after_note = envs
            .iter()
            .find(|e| e["collection"] == "users/notes" && e["kind"] == "after_create")
            .expect("users/notes after_create envelope");
        assert_eq!(after_note["parent"], "users/u1");
        assert_eq!(after_note["path"], "users/u1/notes/n1");
    }

    // 5. Richer SQL filter operators on GET /v1/gift-cards/-/transactions?filter=...
    let list_ids = |filter_q: &str| {
        let router = router.clone();
        let admin = admin.clone();
        let filter_q = filter_q.to_string();
        let encoded: String = filter_q
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        async move {
            let (st, body) = call(
                &router,
                "GET",
                &format!("/v1/gift-cards/-/transactions?filter={encoded}&order_by=id"),
                Some(&admin),
                None,
            )
            .await;
            assert_eq!(st, StatusCode::OK, "filter={filter_q} failed: {body}");
            body["results"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        }
    };

    assert_eq!(list_ids(r#"memo.startsWith("Blue Bottle")"#).await, vec!["tx1"]);
    assert_eq!(list_ids(r#"memo.endsWith("- SF")"#).await, vec!["tx1"]);
    assert_eq!(list_ids(r#"memo.contains("latte")"#).await, vec!["tx2"]);
    assert_eq!(list_ids(r#"tags.contains("coffee")"#).await, vec!["tx1", "tx2"]);
    assert_eq!(list_ids(r#"tags.contains("cof")"#).await, Vec::<String>::new());
    assert_eq!(list_ids(r#""gift" in tags"#).await, vec!["tx3"]);
    assert_eq!(list_ids(r#"kind in ["debit", "refund"]"#).await, vec!["tx1", "tx2"]);
    assert_eq!(list_ids(r#"has(meta.receipt_no)"#).await, vec!["tx1"]);
    assert_eq!(list_ids(r#"has(meta.merchant) && !has(meta.receipt_no)"#).await, vec!["tx2"]);
    assert_eq!(list_ids(r#"!has(meta)"#).await, vec!["tx3"]);
    assert_eq!(
        list_ids(r#"has(parent) && parent.startsWith("gift-cards/") && "coffee" in tags && kind in ["debit", "credit"]"#).await,
        vec!["tx1"]
    );

    // 6. Side-channel protection: non-superuser cannot probe redacted `internal_pin` via new operators!
    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=reader-app",
        Some(&admin),
        Some(json!({
            "display_name": "Reader App",
            "scopes": ["gift-cards/transactions:read"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, app_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/reader-app:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{app_tok_res}");
    let app_tok = app_tok_res["token"].as_str().unwrap();

    for blocked_filter in [
        r#"has(internal_pin)"#,
        r#"internal_pin.startsWith("99")"#,
        r#"internal_pin.contains("SECRET")"#,
        r#"internal_pin in ["9942-SECRET"]"#,
    ] {
        let encoded: String = blocked_filter
            .bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect();
        let (st, body) = call(
            &router,
            "GET",
            &format!("/v1/gift-cards/-/transactions?filter={encoded}"),
            Some(app_tok),
            None,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 for redacted field filter `{blocked_filter}`, got {st}: {body}"
        );
    }
}

#[tokio::test]
async fn field_defaults_constraints_immutability_policies_openapi_and_mcp() {
    let store = Store::open_in_memory().unwrap();
    let hub = Hub::new(
        store,
        Config {
            origin: "http://localhost:8787".into(),
            setup_code: Some("setup-code-fields".into()),
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_server::router(hub);
    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-code-fields",
            "homestead_name": "Fields Test",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    // 1. Schema registration rejects invalid regex, invalid default, and invalid default_now.
    let (st, err) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "bad-regex",
            "fields": [{"name": "code", "kind": "string", "pattern": "[broken"}]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    let (st, err) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "bad-enum-default",
            "fields": [{"name": "status", "kind": "enum", "values": ["open", "closed"], "default": "invalid"}]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    let (st, err) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "bad-default-now",
            "fields": [{"name": "count", "kind": "integer", "default_now": true}]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    // 2. Register a realistic family-apps style collection with defaults, default_now,
    //    constraints, immutable fields, and a CEL create policy referencing `next.visibility`.
    let (st, created_type) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "bookmarks",
            "type_name": "bookmark",
            "fields": [
                {"name": "url", "kind": "string", "required": true, "pattern": "^https?://", "max_length": 200},
                {"name": "visibility", "kind": "enum", "values": ["household", "private"], "default": "private", "required": true, "immutable": true},
                {"name": "status", "kind": "enum", "values": ["pending", "ready", "failed"], "default": "pending"},
                {"name": "saved_at", "kind": "string", "default_now": true},
                {"name": "interval_count", "kind": "integer", "minimum": 1, "maximum": 90, "default": 1},
                {"name": "amount", "kind": "number", "exclusive_minimum": 0},
                {"name": "last_four", "kind": "string", "min_length": 4, "max_length": 4, "pattern": "^[0-9]{4}$"},
                {"name": "day_key", "kind": "string", "pattern": "^\\d{4}-\\d{2}-\\d{2}$", "immutable": true},
                {"name": "tags", "kind": "array", "of": {"kind": "string", "min_length": 1}, "min_items": 1, "max_items": 3, "unique_items": true},
                {"name": "admin_flag", "kind": "bool", "default": false}
            ],
            "policy": {
                "default_posture": "owner_and_grants",
                "create": {
                    "allow": "actor.is_superuser || next.visibility == \"private\""
                },
                "update": {
                    "allow": "actor.is_superuser || record.owner == actor.principal"
                },
                "fields": {
                    "admin_flag": {
                        "write": "actor.is_superuser"
                    }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{created_type}");

    // Create a normal user to verify CEL `next.<field>` sees defaulted values on CREATE.
    let (st, sam_res) = call(
        &router,
        "POST",
        "/v1/users",
        Some(&admin),
        Some(json!({
            "display_name": "Sam",
            "email": "sam@example.com",
            "password": "Password123!"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sam_res}");
    let sam_path = sam_res["path"].as_str().unwrap().to_string();
    let (st, sam_login) = call(
        &router,
        "POST",
        "/v1/auth:signInWithPassword",
        None,
        Some(json!({"email": "sam@example.com", "password": "Password123!"})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sam_login}");
    let sam_tok = sam_login["token"].as_str().unwrap().to_string();

    // 3. Sam creates a bookmark omitting `visibility`, `status`, `saved_at`, `interval_count`, `admin_flag`.
    //    - `next.visibility` defaults to "private", so CEL create policy allows it!
    //    - `admin_flag` was NOT passed by Sam, so `policy.fields.admin_flag.write` doesn't block default.
    let (st, bm) = call(
        &router,
        "POST",
        "/v1/bookmarks",
        Some(&sam_tok),
        Some(json!({
            "owner": sam_path,
            "url": "https://myhomestead.dev",
            "amount": 12.5,
            "last_four": "0421",
            "tags": ["rust", "baas"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bm}");
    assert_eq!(bm["visibility"], "private");
    assert_eq!(bm["status"], "pending");
    assert_eq!(bm["interval_count"], 1);
    assert_eq!(bm["admin_flag"], false);
    assert!(
        bm["saved_at"].as_str().is_some_and(|s| s.ends_with('Z')),
        "expected RFC 3339 UTC timestamp in saved_at, got {}",
        bm["saved_at"]
    );
    let bm_path = bm["path"].as_str().unwrap().to_string();

    // Sam trying to create a "household" bookmark is denied by CEL `next.visibility == "private"`.
    let (st, denied) = call(
        &router,
        "POST",
        "/v1/bookmarks",
        Some(&sam_tok),
        Some(json!({
            "owner": sam_path,
            "url": "https://myhomestead.dev/pub",
            "visibility": "household"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");

    // Sam explicitly passing `admin_flag: true` is denied by field write policy.
    let (st, denied) = call(
        &router,
        "POST",
        "/v1/bookmarks",
        Some(&sam_tok),
        Some(json!({
            "owner": sam_path,
            "url": "https://myhomestead.dev/flag",
            "admin_flag": true
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");

    // 4. PATCH behavior:
    //    a) Clearing optional defaulted field (`status: null`) must NOT reset it to "pending".
    let (st, patched) = call(
        &router,
        "PATCH",
        &format!("/v1/{bm_path}"),
        Some(&sam_tok),
        Some(json!({ "status": null })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert!(patched.get("status").is_none(), "status should stay cleared: {patched}");

    //    b) Echoing same value on immutable field + writing unset immutable `day_key` once -> allowed!
    let (st, patched) = call(
        &router,
        "PATCH",
        &format!("/v1/{bm_path}"),
        Some(&sam_tok),
        Some(json!({
            "visibility": "private",
            "day_key": "2026-12-25",
            "interval_count": 7
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["visibility"], "private");
    assert_eq!(patched["day_key"], "2026-12-25");
    assert_eq!(patched["interval_count"], 7);

    //    c) Changing immutable `visibility` -> 400 Invalid argument.
    let (st, err) = call(
        &router,
        "PATCH",
        &format!("/v1/{bm_path}"),
        Some(&sam_tok),
        Some(json!({ "visibility": "household" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert!(err["detail"].as_str().unwrap_or("").contains("is immutable"), "{err}");

    //    d) Changing previously set immutable `day_key` -> 400 Invalid argument.
    let (st, err) = call(
        &router,
        "PATCH",
        &format!("/v1/{bm_path}"),
        Some(&sam_tok),
        Some(json!({ "day_key": "2026-12-26" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert!(err["detail"].as_str().unwrap_or("").contains("is immutable"), "{err}");

    //    e) Clearing immutable `day_key` with null -> 400 Invalid argument.
    let (st, err) = call(
        &router,
        "PATCH",
        &format!("/v1/{bm_path}"),
        Some(&sam_tok),
        Some(json!({ "day_key": null })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert!(err["detail"].as_str().unwrap_or("").contains("is immutable"), "{err}");

    //    f) Constraint rejections on PATCH (non-integer, exclusive_minimum, pattern, unique_items).
    for bad_patch in [
        json!({"interval_count": 2.5}),
        json!({"interval_count": 0}),
        json!({"amount": 0}),
        json!({"last_four": "12ab"}),
        json!({"tags": ["dup", "dup"]}),
        json!({"tags": ["a", "b", "c", "d"]}),
    ] {
        let (st, err) = call(
            &router,
            "PATCH",
            &format!("/v1/{bm_path}"),
            Some(&sam_tok),
            Some(bad_patch.clone()),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_patch}, got {err}");
    }

    // 5. OpenAPI 3.1 emits constraints, defaults, integer, extensions, and omits defaulted required
    //    fields from BookmarkInput.required while keeping them on Bookmark.required.
    let (st, spec) = call(&router, "GET", "/v1/openapi.json", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    let bm_schema = &spec["components"]["schemas"]["Bookmark"];
    let bm_input = &spec["components"]["schemas"]["BookmarkInput"];
    assert_eq!(bm_schema["properties"]["interval_count"]["type"], "integer");
    assert_eq!(bm_schema["properties"]["interval_count"]["minimum"], 1);
    assert_eq!(bm_schema["properties"]["interval_count"]["maximum"], 90);
    assert_eq!(bm_schema["properties"]["interval_count"]["default"], 1);
    assert_eq!(bm_schema["properties"]["amount"]["exclusiveMinimum"], 0);
    assert_eq!(bm_schema["properties"]["last_four"]["minLength"], 4);
    assert_eq!(bm_schema["properties"]["last_four"]["maxLength"], 4);
    assert_eq!(bm_schema["properties"]["last_four"]["pattern"], "^[0-9]{4}$");
    assert_eq!(bm_schema["properties"]["tags"]["minItems"], 1);
    assert_eq!(bm_schema["properties"]["tags"]["maxItems"], 3);
    assert_eq!(bm_schema["properties"]["tags"]["uniqueItems"], true);
    assert_eq!(bm_schema["properties"]["tags"]["items"]["minLength"], 1);
    assert_eq!(bm_schema["properties"]["saved_at"]["x-homestead-default-now"], true);
    assert_eq!(bm_schema["properties"]["visibility"]["default"], "private");
    assert_eq!(bm_schema["properties"]["visibility"]["x-homestead-immutable"], true);
    let resp_req: Vec<&str> = bm_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let input_req: Vec<&str> = bm_input["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(resp_req.contains(&"visibility"));
    assert!(input_req.contains(&"url"));
    assert!(!input_req.contains(&"visibility"));

    // 6. TypeScript codegen maps `integer` to `number`.
    let ts_res = router
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/types:typescript")
                .header("authorization", format!("Bearer {admin}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ts_res.status(), StatusCode::OK);
    let ts_bytes = ts_res.into_body().collect().await.unwrap().to_bytes();
    let ts = String::from_utf8(ts_bytes.to_vec()).unwrap();
    assert!(ts.contains("interval_count?: number;"), "unexpected TS:\n{ts}");

    // 7. Direct MCP create_record and update_record enforce defaults, constraints, and immutability.
    let (st, mcp_create) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "create_record",
                "arguments": {
                    "collection": "bookmarks",
                    "body": { "url": "https://mcp.example.com" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_create}");
    assert_eq!(mcp_create["result"]["isError"], false, "{mcp_create}");
    let mcp_rec: Value = serde_json::from_str(
        mcp_create["result"]["content"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(mcp_rec["visibility"], "private");
    assert_eq!(mcp_rec["status"], "pending");
    assert_eq!(mcp_rec["interval_count"], 1);
    assert!(mcp_rec["saved_at"].as_str().is_some());

    let (st, mcp_bad_update) = call(
        &router,
        "POST",
        "/mcp",
        Some(&admin),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "update_record",
                "arguments": {
                    "path": mcp_rec["path"].as_str().unwrap(),
                    "patch": { "visibility": "household" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mcp_bad_update}");
    assert_eq!(mcp_bad_update["result"]["isError"], true, "{mcp_bad_update}");
}

#[tokio::test]
async fn proposals_sse_and_bridge_app_decisions() {
    let hub = std::sync::Arc::new(
        Hub::new(
            Store::open_in_memory().unwrap(),
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("setup-proposals-bridge".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());
    let (st, setup) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "setup_code": "setup-proposals-bridge",
            "homestead_name": "Bridge Lab",
            "email": "alex@example.com",
            "password": "strong-password-123",
            "display_name": "Alex"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{setup}");
    let admin = setup["token"].as_str().unwrap().to_string();

    // 1. Create a collection where agent writes require a proposal.
    let (st, body) = call(
        &router,
        "POST",
        "/v1/types",
        Some(&admin),
        Some(json!({
            "name": "orders",
            "type_name": "order",
            "fields": [
                { "name": "item", "kind": "string", "required": true },
                { "name": "amount", "kind": "number", "required": true }
            ],
            "policy": {
                "create": { "require_proposal": "actor.is_agent" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");

    // 2. Agent tokens MUST NOT be allowed to hold `proposals:decide`.
    let (st, bad_agent) = call(
        &router,
        "POST",
        "/v1/apps?id=rogue-agent",
        Some(&admin),
        Some(json!({
            "display_name": "Rogue Agent",
            "client_kind": "agent",
            "scopes": ["orders:write", "proposals:decide"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad_agent}");

    // 3. Register a normal agent (`orders:write`) and a non-agent bridge (`proposals:read,proposals:decide`).
    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=buyer-agent",
        Some(&admin),
        Some(json!({
            "display_name": "Buyer Agent",
            "client_kind": "agent",
            "scopes": ["orders:write"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, agent_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/buyer-agent:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let agent_tok = agent_tok_res["token"].as_str().unwrap().to_string();

    let (st, _) = call(
        &router,
        "POST",
        "/v1/apps?id=slack-bridge",
        Some(&admin),
        Some(json!({
            "display_name": "Slack Bridge",
            "client_kind": "app",
            "scopes": ["proposals:read", "proposals:decide"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, bridge_tok_res) = call(
        &router,
        "POST",
        "/v1/apps/slack-bridge:issueToken",
        Some(&admin),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bridge_tok = bridge_tok_res["token"].as_str().unwrap().to_string();

    // Verify least-privilege: bridge token cannot read `orders` directly!
    let (st, _) = call(&router, "GET", "/v1/orders", Some(&bridge_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Open SSE stream on `/v1/changes:stream?collections=proposals` using the bridge token.
    let sse_req = Request::builder()
        .method("GET")
        .uri("/v1/changes:stream?collections=proposals")
        .header("authorization", format!("Bearer {bridge_tok}"))
        .body(Body::empty())
        .unwrap();
    let sse_resp = router.clone().oneshot(sse_req).await.unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let mut sse_body = sse_resp.into_body();
    let (ev, _, _) = next_sse_frame(&mut sse_body).await.expect("ready frame");
    assert_eq!(ev, "ready");

    // 5. Agent submits a gated write -> returns 202 and streams a pending proposal event!
    let (st, op_res) = call(
        &router,
        "POST",
        "/v1/orders?id=ord-1",
        Some(&agent_tok),
        Some(json!({ "item": "Standing desk", "amount": 650 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op_res}");
    let prop_path = op_res["metadata"]["proposal"].as_str().unwrap().to_string();

    let (ev, _, pending_ev) = next_sse_frame(&mut sse_body)
        .await
        .expect("pending proposal frame");
    assert_eq!(ev, "upsert");
    assert_eq!(pending_ev["collection"], "proposals");
    assert_eq!(pending_ev["path"], prop_path);
    assert_eq!(pending_ev["record"]["status"], "pending");

    // 6. Agent cannot approve its own proposal; bridge approves it with Slack attribution note!
    let (st, _) = call(
        &router,
        "POST",
        &format!("/v1/{prop_path}:approve"),
        Some(&agent_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, approved_res) = call(
        &router,
        "POST",
        &format!("/v1/{prop_path}:approve"),
        Some(&bridge_tok),
        Some(json!({ "note": "Approved in Slack by @alex" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved_res}");
    assert_eq!(approved_res["proposal"]["status"], "approved");
    assert_eq!(approved_res["proposal"]["decided_by"], "apps/slack-bridge");
    assert_eq!(
        approved_res["proposal"]["decision_note"],
        "Approved in Slack by @alex"
    );

    // 7. SSE stream receives the approved update event immediately!
    let (ev, _, approved_ev) = next_sse_frame(&mut sse_body)
        .await
        .expect("approved proposal frame");
    assert_eq!(ev, "upsert");
    assert_eq!(approved_ev["path"], prop_path);
    assert_eq!(approved_ev["record"]["status"], "approved");
    assert_eq!(approved_ev["record"]["decided_by"], "apps/slack-bridge");

    // 8. Verify the order record was committed atomically.
    let (st, rec) = call(&router, "GET", "/v1/orders/ord-1", Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK, "{rec}");
    assert_eq!(rec["item"], "Standing desk");
    drop(hub);
}

#[tokio::test]
async fn s3_blob_backend_upload_download_range_head_etag_and_delete() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use axum::extract::{Path as AxumPath, State as AxumState};
    use axum::routing::any;
    use axum::Router as AxumRouter;
    use homestead_core::{S3BlobBackend, S3BlobConfig};

    #[derive(Default)]
    struct MockS3State {
        objects: Mutex<HashMap<String, Vec<u8>>>,
        auth_headers: Mutex<Vec<String>>,
    }

    async fn mock_s3_handler(
        AxumState(state): AxumState<Arc<MockS3State>>,
        AxumPath(key): AxumPath<String>,
        method: axum::http::Method,
        headers: axum::http::HeaderMap,
        body: axum::body::Bytes,
    ) -> axum::response::Response {
        use axum::response::IntoResponse;

        let auth = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if !auth.starts_with("AWS4-HMAC-SHA256 ") {
            return (StatusCode::FORBIDDEN, "missing sigv4").into_response();
        }
        state.auth_headers.lock().unwrap().push(auth);

        match method {
            axum::http::Method::HEAD => {
                if let Some(bytes) = state.objects.lock().unwrap().get(&key) {
                    (
                        StatusCode::OK,
                        [(axum::http::header::CONTENT_LENGTH, bytes.len().to_string())],
                    )
                        .into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }
            axum::http::Method::PUT => {
                state
                    .objects
                    .lock()
                    .unwrap()
                    .insert(key, body.to_vec());
                StatusCode::OK.into_response()
            }
            axum::http::Method::GET => {
                let Some(bytes) = state.objects.lock().unwrap().get(&key).cloned() else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                if let Some(range_hdr) = headers
                    .get(axum::http::header::RANGE)
                    .and_then(|v| v.to_str().ok())
                {
                    if let Some(spec) = range_hdr.strip_prefix("bytes=") {
                        if let Some((s_str, e_str)) = spec.split_once('-') {
                            let s: usize = s_str.parse().unwrap_or(0);
                            let e: usize = e_str.parse().unwrap_or(bytes.len().saturating_sub(1));
                            let slice = bytes[s..=(e.min(bytes.len() - 1))].to_vec();
                            return (StatusCode::PARTIAL_CONTENT, slice).into_response();
                        }
                    }
                }
                (StatusCode::OK, bytes).into_response()
            }
            axum::http::Method::DELETE => {
                state.objects.lock().unwrap().remove(&key);
                StatusCode::NO_CONTENT.into_response()
            }
            _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
        }
    }

    let s3_state = Arc::new(MockS3State::default());
    let s3_app = AxumRouter::new()
        .route("/{*key}", any(mock_s3_handler))
        .with_state(s3_state.clone());
    let s3_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let s3_addr = s3_listener.local_addr().unwrap();
    let s3_handle = tokio::spawn(async move {
        let _ = axum::serve(s3_listener, s3_app).await;
    });

    let backend = Arc::new(
        S3BlobBackend::new(S3BlobConfig {
            bucket: "church-blobs".into(),
            endpoint: Some(format!("http://{s3_addr}")),
            region: "auto".into(),
            prefix: "grace".into(),
            access_key_id: "R2TESTKEY".into(),
            secret_access_key: "r2-test-secret".into(),
            session_token: None,
            path_style: true,
        })
        .unwrap(),
    );

    let store = Store::open_in_memory_with_blob_backend(backend).unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: Some("test-setup".into()),
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = homestead_server::router_shared(hub.clone());
    let (_, su) = call(
        &router,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        Some(json!({
            "email": "admin@example.com",
            "password": "password1234",
            "display_name": "Admin",
            "setup_code": "test-setup"
        })),
    )
    .await;
    let admin = su["token"].as_str().unwrap().to_string();

    // 1. Upload blob via HTTP -> streamed to mock S3 with SigV4.
    let payload = b"0123456789abcdefghij";
    let upload_req = Request::builder()
        .method("POST")
        .uri("/v1/blobs?owner=household")
        .header("authorization", format!("Bearer {admin}"))
        .header("content-type", "text/plain")
        .body(Body::from(payload.to_vec()))
        .unwrap();
    let upload_res = router.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_res.status(), StatusCode::OK);
    let upload_json: Value =
        serde_json::from_slice(&upload_res.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let blob_id = upload_json["id"].as_str().unwrap().to_string();
    let sha = upload_json["sha256"].as_str().unwrap().to_string();
    let expected_s3_key = format!("church-blobs/grace/{}/{sha}", &sha[..2]);
    assert_eq!(
        s3_state.objects.lock().unwrap().get(&expected_s3_key).map(Vec::as_slice),
        Some(payload.as_slice())
    );

    // 2. Metadata GET works without local files.
    let (st, meta) = call(&router, "GET", &format!("/v1/blobs/{blob_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(meta["size_bytes"], payload.len() as i64);

    // 3. HEAD :download succeeds with Content-Length + ETag.
    let head_req = Request::builder()
        .method("HEAD")
        .uri(format!("/v1/blobs/{blob_id}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let head_res = router.clone().oneshot(head_req).await.unwrap();
    assert_eq!(head_res.status(), StatusCode::OK);
    assert_eq!(
        head_res.headers().get("content-length").unwrap().to_str().unwrap(),
        payload.len().to_string()
    );
    let etag = head_res.headers().get("etag").unwrap().to_str().unwrap().to_string();

    // 4. Full GET :download streams exact bytes from mock S3.
    let dl_req = Request::builder()
        .method("GET")
        .uri(format!("/v1/blobs/{blob_id}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .body(Body::empty())
        .unwrap();
    let dl_res = router.clone().oneshot(dl_req).await.unwrap();
    assert_eq!(dl_res.status(), StatusCode::OK);
    assert_eq!(
        dl_res.into_body().collect().await.unwrap().to_bytes().as_ref(),
        payload
    );

    // 5. Range GET :download returns 206 Partial Content with exact slice.
    let range_req = Request::builder()
        .method("GET")
        .uri(format!("/v1/blobs/{blob_id}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .header("range", "bytes=4-9")
        .body(Body::empty())
        .unwrap();
    let range_res = router.clone().oneshot(range_req).await.unwrap();
    assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        range_res.headers().get("content-range").unwrap().to_str().unwrap(),
        format!("bytes 4-9/{}", payload.len())
    );
    assert_eq!(
        range_res.into_body().collect().await.unwrap().to_bytes().as_ref(),
        b"456789"
    );

    // 6. If-None-Match returns 304 Not Modified.
    let inm_req = Request::builder()
        .method("GET")
        .uri(format!("/v1/blobs/{blob_id}:download"))
        .header("authorization", format!("Bearer {admin}"))
        .header("if-none-match", &etag)
        .body(Body::empty())
        .unwrap();
    let inm_res = router.clone().oneshot(inm_req).await.unwrap();
    assert_eq!(inm_res.status(), StatusCode::NOT_MODIFIED);

    // 7. DELETE removes object from mock S3.
    let (st, _) = call(&router, "DELETE", &format!("/v1/blobs/{blob_id}"), Some(&admin), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!s3_state.objects.lock().unwrap().contains_key(&expected_s3_key));
    assert!(!s3_state.auth_headers.lock().unwrap().is_empty());

    s3_handle.abort();
    drop(hub);
}





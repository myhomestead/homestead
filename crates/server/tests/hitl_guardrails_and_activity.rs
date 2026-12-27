use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use homestead_core::{
    manifest::PlanOptions, parse_manifest, Collection, CollectionPolicy, Field, Kind, Store,
    VerbPolicy,
};
use homestead_server::{router_shared, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn test_config() -> Config {
    Config {
        origin: "http://localhost:8787".into(),
        setup_code: None,
        sandbox: None,
        local_key: None,
    }
}

async fn send(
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
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(b.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, json)
}

async fn mcp_call_with_session(
    app: &axum::Router,
    token: &str,
    session_id: Option<&str>,
    method: &str,
    params: Value,
) -> (StatusCode, Option<String>, Value) {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(sid) = session_id {
        builder = builder.header("Mcp-Session-Id", sid);
    }
    let req = builder
        .body(Body::from(
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params,
            })
            .to_string(),
        ))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let out_sid = resp
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    (status, out_sid, json)
}

fn setup_hub() -> (Arc<Hub>, axum::Router, String) {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let token = issued.token;
    store
        .register_collection(
            &Collection {
                name: "expenses".into(),
                parent: None,
                type_name: "expense".into(),
                id_prefix: "ex".into(),
                description: "Team expenses".into(),
                fields: vec![
                    Field::new("description", Kind::string()),
                    Field::new("category", Kind::string()),
                    Field::new("amount", Kind::number()),
                ],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(VerbPolicy {
                        allow: Some("actor.is_authenticated == true".into()),
                        ..Default::default()
                    }),
                    create: Some(VerbPolicy {
                        allow: Some("actor.is_authenticated == true".into()),
                        deny: None,
                        require_proposal: Some(
                            "actor.is_agent == true && input.amount > 100".into(),
                        ),
                    }),
                    update: Some(VerbPolicy {
                        allow: Some("actor.is_authenticated == true".into()),
                        ..Default::default()
                    }),
                    delete: Some(VerbPolicy {
                        allow: Some("actor.is_authenticated == true".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            },
            &su.path,
        )
        .unwrap();
    let hub = Arc::new(Hub::new(store, test_config()).unwrap());
    let app = router_shared(hub.clone());
    (hub, app, token)
}

#[tokio::test]
async fn proposal_revision_loop_with_comments_operation_wakeup_and_mcp_revise() {
    let (hub, app, admin_token) = setup_hub();
    let agent = hub
        .store
        .create_app_with_kind(
            Some("reviser-bot"),
            "Reviser Bot",
            vec!["expenses:read".into(), "expenses:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = hub.store.issue_app_token(&agent.id).unwrap().token;

    // 1) Agent attempts an expense > 100 -> 202 Accepted Proposal + Operation
    let (st, op) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Team dinner", "amount": 250.0, "category": "meals" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "create: {op}");
    let op_id = op["id"].as_str().unwrap().to_string();
    let prop_path = op["metadata"]["proposal"].as_str().unwrap().to_string();
    let prop_id = prop_path.strip_prefix("proposals/").unwrap().to_string();

    // Capture current change cursor before requesting changes
    let (st, before_changes) = send(&app, Method::GET, "/v1/changes", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let cursor_before = before_changes["next_cursor"].as_str().unwrap_or("0").to_string();

    // 2) Reviewer calls :requestChanges -> transitions to needs_revision & wakes operation change feed
    let (st, req_res) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{prop_id}:requestChanges"),
        Some(&admin_token),
        Some(json!({ "note": "Split out alcohol and lower amount to 140" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "requestChanges: {req_res}");
    assert_eq!(req_res["proposal"]["status"], "needs_revision");
    assert_eq!(req_res["operation"]["done"], false);
    assert_eq!(
        req_res["operation"]["metadata"]["status"],
        "needs_revision"
    );
    assert_eq!(
        req_res["operation"]["metadata"]["revision_note"],
        "Split out alcohol and lower amount to 140"
    );

    // Verify change event was emitted on operations/{op_id} so SSE-waiting agents wake up!
    let (st, after_changes) = send(
        &app,
        Method::GET,
        &format!("/v1/changes?since={cursor_before}"),
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let op_events: Vec<&Value> = after_changes["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["collection"] == "operations" && e["id"] == op_id)
        .collect();
    assert!(
        !op_events.is_empty(),
        "expected SSE wakeup change event on operations/{op_id}: {after_changes}"
    );

    // Verify proposal detail includes the request_changes comment
    let (st, detail) = send(
        &app,
        Method::GET,
        &format!("/v1/proposals/{prop_id}"),
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["comments"].as_array().unwrap().len(), 1);
    assert_eq!(detail["comments"][0]["kind"], "request_changes");

    // 3) Agent revises the proposal via MCP `revise_proposal` tool
    let (st, _, mcp_res) = mcp_call_with_session(
        &app,
        &agent_tok,
        None,
        "tools/call",
        json!({
            "name": "revise_proposal",
            "arguments": {
                "proposal_id": prop_id,
                "note": "Removed alcohol; reduced total to 140",
                "changes": [{
                    "op": "record_create",
                    "collection": "expenses",
                    "body": { "description": "Team dinner (food only)", "amount": 140.0, "category": "meals" }
                }]
            }
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "mcp revise: {mcp_res}");
    assert_eq!(mcp_res["result"]["isError"], false, "mcp err: {mcp_res}");

    // Verify status returned to pending and comment thread now has 2 entries
    let (st, detail2) = send(
        &app,
        Method::GET,
        &format!("/v1/proposals/{prop_id}"),
        Some(&admin_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail2["status"], "pending");
    let comments = detail2["comments"].as_array().unwrap();
    assert_eq!(comments.len(), 2);
    assert_eq!(comments[0]["kind"], "request_changes");
    assert_eq!(comments[1]["kind"], "revision");

    // 4) Human approves revised proposal -> created expense has amount 140
    let (st, approved) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin_token),
        Some(json!({ "note": "Thanks for revising" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve: {approved}");
    assert_eq!(approved["operation"]["done"], true);
    assert_eq!(approved["operation"]["response"]["amount"], 140.0);
}

#[tokio::test]
async fn per_proposal_one_click_undo_reverts_create_update_delete_and_links() {
    let (_hub, app, admin_token) = setup_hub();

    // Seed two existing expenses
    let (st, ex1) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&admin_token),
        Some(json!({ "description": "Coffee", "category": "meals", "amount": 12.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ex1_path = ex1["path"].as_str().unwrap().to_string();

    let (st, ex2) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&admin_token),
        Some(json!({ "description": "Old receipt", "category": "misc", "amount": 5.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ex2_path = ex2["path"].as_str().unwrap().to_string();

    // Create a multi-op proposal: create + update + delete + link
    let (st, op) = send(
        &app,
        Method::POST,
        "/v1/proposals",
        Some(&admin_token),
        Some(json!({
            "title": "Reorganize expenses",
            "changes": [
                {
                    "op": "record_create",
                    "collection": "expenses",
                    "body": { "description": "Flight", "category": "travel", "amount": 400.0 }
                },
                {
                    "op": "record_update",
                    "path": ex1_path,
                    "patch": { "amount": 99.0, "category": "travel" }
                },
                {
                    "op": "record_delete",
                    "path": ex2_path
                },
                {
                    "op": "link_create",
                    "from_path": "$ref:0",
                    "relation": "related_to",
                    "to_path": ex1_path
                }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "propose: {op}");
    let prop_id = op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .strip_prefix("proposals/")
        .unwrap()
        .to_string();

    // Approve proposal
    let (st, app_res) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{prop_id}:approve"),
        Some(&admin_token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve: {app_res}");
    assert_eq!(app_res["proposal"]["can_undo"], true);
    let created_path = app_res["operation"]["response"]["results"][0]["path"]
        .as_str()
        .unwrap()
        .to_string();

    // Confirm mutations were applied
    let (st, cur_ex1) = send(&app, Method::GET, &format!("/v1/{ex1_path}"), Some(&admin_token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cur_ex1["amount"], 99.0);
    assert_eq!(cur_ex1["category"], "travel");

    // 1-click Undo!
    let (st, undo_res) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{prop_id}:undo"),
        Some(&admin_token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "undo: {undo_res}");
    assert_eq!(undo_res["proposal"]["can_undo"], false);
    assert!(undo_res["proposal"]["undone_time"].as_str().is_some());
    assert_eq!(undo_res["undo"]["deleted"], 1);
    assert_eq!(undo_res["undo"]["restored"], 2);

    // Verify all 4 mutations were cleanly reversed
    let (st, created_after) = send(
        &app,
        Method::GET,
        &format!("/v1/{created_path}"),
        Some(&admin_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(created_after["delete_time"].as_str().is_some());

    let (st, ex1_after) = send(&app, Method::GET, &format!("/v1/{ex1_path}"), Some(&admin_token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ex1_after["amount"], 12.0);
    assert_eq!(ex1_after["category"], "meals");

    let (st, ex2_after) = send(&app, Method::GET, &format!("/v1/{ex2_path}"), Some(&admin_token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(ex2_after["delete_time"].is_null());

    // Second undo fails with 412 FailedPrecondition
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{prop_id}:undo"),
        Some(&admin_token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::PRECONDITION_FAILED);
}

#[tokio::test]
async fn global_agent_kill_switch_all_four_modes() {
    let (hub, app, admin_token) = setup_hub();

    // Capabilities advertises PR 4 features
    let (st, caps) = send(&app, Method::GET, "/v1/capabilities", Some(&admin_token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(caps["features"]["proposal_revisions"], true);
    assert_eq!(caps["features"]["proposal_undo"], true);
    assert_eq!(caps["features"]["agent_guardrails"], true);

    let agent = hub
        .store
        .create_app_with_kind(
            Some("worker-bot"),
            "Worker Bot",
            vec!["expenses:read".into(), "expenses:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = hub.store.issue_app_token(&agent.id).unwrap().token;

    // Agent CANNOT change global guardrails
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/homestead/agent-guardrails",
        Some(&agent_tok),
        Some(json!({ "agent_mode": "active" })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 1) Active mode: small write succeeds directly
    let (st, created) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Pen", "amount": 5.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "active write: {created}");
    let rec_path = created["path"].as_str().unwrap().to_string();

    // 2) Propose-only mode: small write downgrades to 202 Proposal; read still works
    let (st, g) = send(
        &app,
        Method::PATCH,
        "/v1/homestead/agent-guardrails",
        Some(&admin_token),
        Some(json!({ "agent_mode": "propose_only" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "set propose_only: {g}");
    assert_eq!(g["agent_mode"], "propose_only");

    let (st, prop_op) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Notebook", "amount": 8.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "propose_only write: {prop_op}");

    let (st, explain) = send(
        &app,
        Method::POST,
        "/v1/policies:explain",
        Some(&agent_tok),
        Some(json!({ "verb": "create", "resource": "expenses", "input": { "amount": 8.0 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "explain: {explain}");
    assert_eq!(explain["decision"], "require_proposal");
    assert!(explain["trace"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["layer"] == "agent_guardrails"));

    // 3) Read-only mode: reads succeed, writes AND explicit proposals are 403
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/homestead/agent-guardrails",
        Some(&admin_token),
        Some(json!({ "agent_mode": "read_only" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send(&app, Method::GET, "/v1/expenses", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Blocked", "amount": 5.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, _) = send(
        &app,
        Method::POST,
        "/v1/proposals",
        Some(&agent_tok),
        Some(json!({
            "changes": [{ "op": "record_create", "collection": "expenses", "body": { "description": "Blocked", "amount": 5.0 } }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4) Paused kill switch: agent list, read, write, AND MCP all return 503; admin still works!
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/homestead/agent-guardrails",
        Some(&admin_token),
        Some(json!({ "agent_mode": "paused" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send(&app, Method::GET, "/v1/expenses", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let (st, _) = send(&app, Method::GET, &format!("/v1/{rec_path}"), Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    let (st, _, _) = mcp_call_with_session(&app, &agent_tok, None, "tools/list", json!({})).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // Human superuser is unaffected by agent pause
    let (st, _) = send(&app, Method::GET, "/v1/expenses", Some(&admin_token), None).await;
    assert_eq!(st, StatusCode::OK);

    // Restore active
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/homestead/agent-guardrails",
        Some(&admin_token),
        Some(json!({ "agent_mode": "active" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send(&app, Method::GET, "/v1/expenses", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn per_agent_write_rate_circuit_breakers_and_manifest_roundtrip() {
    let (hub, app, admin_token) = setup_hub();

    let agent = hub
        .store
        .create_app_with_kind(
            Some("fast-bot"),
            "Fast Bot",
            vec!["expenses:read".into(), "expenses:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = hub.store.issue_app_token(&agent.id).unwrap().token;

    // Configure max_writes_per_hour = 2, on_limit = require_proposal
    let (st, wl) = send(
        &app,
        Method::PATCH,
        "/v1/apps/fast-bot/guardrails",
        Some(&admin_token),
        Some(json!({
            "max_writes_per_hour": 2,
            "max_deletes_per_day": 1,
            "on_limit": "require_proposal"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "set guardrails: {wl}");
    assert_eq!(wl["max_writes_per_hour"], 2);

    // Writes 1 & 2 succeed directly
    let (st, r1) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Item 1", "amount": 10.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "write 1: {r1}");
    let r1_path = r1["path"].as_str().unwrap().to_string();

    let (st, r2) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Item 2", "amount": 10.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "write 2: {r2}");

    // Write 3 exceeds max_writes_per_hour=2 -> downgraded to 202 Proposal!
    let (st, r3) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Item 3", "amount": 10.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "write 3 should propose: {r3}");

    // Switch on_limit to "deny" -> next write returns 429 Too Many Requests!
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/apps/fast-bot/guardrails",
        Some(&admin_token),
        Some(json!({
            "max_writes_per_hour": 2,
            "max_deletes_per_day": 1,
            "on_limit": "deny"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, denied) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Item 4", "amount": 10.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "write 4: {denied}");

    // Raise write cap so we can verify delete circuit breaker (max_deletes_per_day = 1)
    let (st, _) = send(
        &app,
        Method::PATCH,
        "/v1/apps/fast-bot/guardrails",
        Some(&admin_token),
        Some(json!({
            "max_writes_per_hour": 50,
            "max_deletes_per_day": 1,
            "on_limit": "deny"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send(
        &app,
        Method::DELETE,
        &format!("/v1/{r1_path}"),
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let r2_path = r2["path"].as_str().unwrap().to_string();
    let (st, del2) = send(
        &app,
        Method::DELETE,
        &format!("/v1/{r2_path}"),
        Some(&agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "delete 2: {del2}");

    // Manifest write_limits round-trip
    let yaml = r#"
api_version: homestead/v1
blueprint:
  id: guarded-agents
  name: Guarded Agents
agents:
  capped-bot:
    display_name: Capped Bot
    kind: agent
    scopes: [expenses:read, expenses:write]
    write_limits:
      max_writes_per_hour: 15
      max_deletes_per_day: 2
      on_limit: require_proposal
"#;
    let manifest = parse_manifest(yaml).unwrap();
    hub.store
        .apply_blueprint(&manifest, &PlanOptions::default(), "test")
        .unwrap();
    let stored = hub
        .store
        .get_agent_write_limits("capped-bot")
        .unwrap()
        .unwrap();
    assert_eq!(stored.max_writes_per_hour, Some(15));
    assert_eq!(stored.max_deletes_per_day, Some(2));
    let exported = hub
        .store
        .export_manifest(Some("guarded-agents"), false)
        .unwrap();
    assert_eq!(
        exported.agents["capped-bot"]
            .write_limits
            .as_ref()
            .unwrap()
            .max_writes_per_hour,
        Some(15)
    );
}

#[tokio::test]
async fn mcp_sessions_admin_observability_endpoint() {
    let (hub, app, admin_token) = setup_hub();
    let agent = hub
        .store
        .create_app_with_kind(
            Some("obs-bot"),
            "Obs Bot",
            vec!["expenses:read".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = hub.store.issue_app_token(&agent.id).unwrap().token;

    // Agent initializes MCP session and subscribes to expenses
    let (st, sid, init_res) = mcp_call_with_session(
        &app,
        &agent_tok,
        None,
        "initialize",
        json!({ "protocolVersion": "2025-03-26", "clientInfo": { "name": "test" } }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "init: {init_res}");
    let sid = sid.expect("expected Mcp-Session-Id header");

    let (st, _, sub_res) = mcp_call_with_session(
        &app,
        &agent_tok,
        Some(&sid),
        "resources/subscribe",
        json!({ "uri": "homestead://collections/expenses" }),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "subscribe: {sub_res}");

    // Non-admin agent gets 403 on /v1/mcp/sessions
    let (st, _) = send(&app, Method::GET, "/v1/mcp/sessions", Some(&agent_tok), None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Admin sees the live session and its subscription
    let (st, sessions) = send(
        &app,
        Method::GET,
        "/v1/mcp/sessions",
        Some(&admin_token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sessions: {sessions}");
    let list = sessions["results"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["session_id"], sid);
    assert_eq!(list[0]["principal"], "apps/obs-bot");
    assert_eq!(list[0]["subscription_count"], 1);
    assert_eq!(list[0]["subscriptions"][0], "homestead://collections/expenses");
}

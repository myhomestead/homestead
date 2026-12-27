use std::sync::Arc;
use std::time::Duration;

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

fn sandbox_config() -> Config {
    Config {
        origin: "http://localhost:8787".into(),
        setup_code: None,
        sandbox: Some("test-pr3".into()),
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

async fn send_raw(
    app: &axum::Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, String) {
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
    (status, String::from_utf8_lossy(&bytes).to_string())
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
                description: "Expenses".into(),
                fields: vec![
                    Field::new("description", Kind::string()),
                    Field::new("category", Kind::string()),
                    Field::new("amount", Kind::number()),
                ],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    create: Some(VerbPolicy {
                        allow: Some("actor.is_authenticated == true".into()),
                        deny: None,
                        require_proposal: Some(
                            "actor.is_agent == true && input.amount > 100".into(),
                        ),
                    }),
                    ..Default::default()
                }),
            },
            &su.path,
        )
        .unwrap();
    store
        .register_collection(
            &Collection {
                name: "digests".into(),
                parent: None,
                type_name: "digest".into(),
                id_prefix: "dg".into(),
                description: "Digests".into(),
                fields: vec![
                    Field::new("summary", Kind::string()),
                    Field::new("score", Kind::integer()),
                ],
                policy: None,
            },
            &su.path,
        )
        .unwrap();
    let hub = Arc::new(Hub::new(store, sandbox_config()).unwrap());
    let app = router_shared(hub.clone());
    (hub, app, token)
}

#[tokio::test]
async fn schedules_crud_manual_trigger_and_due_dispatch() {
    let (hub, app, token) = setup_hub();
    let store = &hub.store;

    // Capabilities advertises schedules & openai_proxy
    let (st, caps) = send(&app, Method::GET, "/v1/capabilities", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(caps["features"]["schedules"], true);
    assert_eq!(caps["features"]["openai_proxy"], true);

    // Create a pull worker
    let (st, w) = send(
        &app,
        Method::POST,
        "/v1/workers",
        Some(&token),
        Some(json!({ "id": "cron-worker", "display_name": "Cron Worker" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "worker create: {w}");
    let worker_token = w["token"].as_str().unwrap().to_string();

    // Create a schedule targeting the worker
    let (st, sched) = send(
        &app,
        Method::POST,
        "/v1/schedules",
        Some(&token),
        Some(json!({
            "id": "nightly-sync",
            "display_name": "Nightly Sync",
            "cron_expr": "0 3 * * *",
            "target_kind": "worker",
            "worker_id": "cron-worker",
            "input": { "batch": "nightly" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "schedule create: {sched}");
    assert_eq!(sched["id"], "nightly-sync");
    assert_eq!(sched["enabled"], true);
    assert!(sched["next_run_time"].as_str().is_some());

    // List & Get
    let (st, list) = send(&app, Method::GET, "/v1/schedules", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list["results"].as_array().unwrap().len(), 1);

    let (st, fetched) = send(
        &app,
        Method::GET,
        "/v1/schedules/nightly-sync",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fetched["cron_expr"], "0 3 * * *");

    // Disable then re-enable
    let (st, patched) = send(
        &app,
        Method::PATCH,
        "/v1/schedules/nightly-sync",
        Some(&token),
        Some(json!({ "enabled": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["enabled"], false);
    assert!(patched["next_run_time"].is_null());

    let (st, patched) = send(
        &app,
        Method::PATCH,
        "/v1/schedules/nightly-sync",
        Some(&token),
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["enabled"], true);
    assert!(patched["next_run_time"].as_str().is_some());

    // Manual :trigger enqueues a pull invocation
    let (st, trig) = send(
        &app,
        Method::POST,
        "/v1/schedules/nightly-sync:trigger",
        Some(&token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "trigger: {trig}");
    let inv_id = trig["id"].as_str().unwrap().to_string();

    // Worker polls and completes the scheduled invocation
    let (st, lease) = send(
        &app,
        Method::POST,
        "/v1/workers/cron-worker:poll",
        Some(&worker_token),
        Some(json!({ "max_items": 5, "wait_ms": 100 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll: {lease}");
    let items = lease["invocations"].as_array().unwrap();
    assert_eq!(items.len(), 1, "poll items: {lease}");
    assert_eq!(items[0]["invocation_id"], inv_id);
    assert_eq!(items[0]["schedule_id"], "nightly-sync");
    assert_eq!(items[0]["input"]["batch"], "nightly");
    let lease_token = items[0]["lease_token"].as_str().unwrap().to_string();

    let (st, done) = send(
        &app,
        Method::POST,
        &format!("/v1/invocations/{inv_id}:complete"),
        Some(&worker_token),
        Some(json!({
            "lease_token": lease_token,
            "status": "succeeded",
            "response": { "synced": 12 }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "complete: {done}");

    // Test due schedule claiming by backdating next_run_time
    store
        .set_schedule_next_run_time("nightly-sync", "2020-01-01T00:00:00Z")
        .unwrap();
    let due = store.claim_due_schedules(4).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].target_id, "nightly-sync");

    // AI schedule with mode="propose" stages a Proposal automatically with zero workers
    let (st, ai_sched) = send(
        &app,
        Method::POST,
        "/v1/schedules",
        Some(&token),
        Some(json!({
            "id": "daily-digest",
            "display_name": "Daily Digest",
            "cron_expr": "@daily",
            "target_kind": "ai",
            "ai_config": {
                "prompt": "Generate daily digest for {{schedule_id}}",
                "tier": "fast",
                "mode": "propose",
                "target_collection": "digests",
                "output_schema": {
                    "type": "object",
                    "properties": {
                        "summary": { "type": "string" }
                    },
                    "required": ["summary"]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ai schedule create: {ai_sched}");

    let (st, ai_trig) = send(
        &app,
        Method::POST,
        "/v1/schedules/daily-digest:trigger",
        Some(&token),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ai trigger: {ai_trig}");
    let ai_inv_id = ai_trig["id"].as_str().unwrap().to_string();

    // Poll until background AI outbox runner completes the invocation and stages a Proposal
    let mut succeeded = false;
    for _ in 0..40 {
        let (_, inv) = send(
            &app,
            Method::GET,
            &format!("/v1/invocations/{ai_inv_id}"),
            Some(&token),
            None,
        )
        .await;
        if inv["status"] == "succeeded" {
            assert!(inv["result"]["proposal"].as_str().is_some(), "inv: {inv}");
            succeeded = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(succeeded, "AI scheduled invocation did not complete in time");

    let (st, props) = send(&app, Method::GET, "/v1/proposals", Some(&token), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !props["results"].as_array().unwrap().is_empty(),
        "expected AI schedule to stage a proposal: {props}"
    );

    // Delete schedule
    let (st, _) = send(
        &app,
        Method::DELETE,
        "/v1/schedules/nightly-sync",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn declarative_ai_before_after_hooks_and_custom_action() {
    let (_hub, app, token) = setup_hub();

    // 1) Synchronous before_create AI hook in mutate mode enriches `category`
    let (st, h1) = send(
        &app,
        Method::POST,
        "/v1/hooks",
        Some(&token),
        Some(json!({
            "id": "ai-categorize-expense",
            "collection": "expenses",
            "event": "before_create",
            "transport": "ai",
            "mutates_fields": ["category"],
            "ai_config": {
                "prompt": "Categorize expense: {{record.description}}",
                "tier": "fast",
                "mode": "mutate",
                "schema": {
                    "type": "object",
                    "properties": {
                        "category": { "type": "string" }
                    },
                    "required": ["category"]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "before ai hook: {h1}");

    // 2) Asynchronous after_create AI hook in record_create mode creates a digest record
    let (st, h2) = send(
        &app,
        Method::POST,
        "/v1/hooks",
        Some(&token),
        Some(json!({
            "id": "ai-expense-digest",
            "collection": "expenses",
            "event": "after_create",
            "transport": "ai",
            "ai_config": {
                "prompt": "Summarize new expense {{record.description}}",
                "tier": "fast",
                "mode": "record_create",
                "target_collection": "digests",
                "schema": {
                    "type": "object",
                    "properties": {
                        "summary": { "type": "string" }
                    },
                    "required": ["summary"]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "after ai hook: {h2}");

    // Create an expense without specifying `category` -> before_create AI hook populates it!
    let (st, exp) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&token),
        Some(json!({ "description": "Cloud hosting bill", "amount": 42.5 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create expense: {exp}");
    assert!(
        exp["category"].as_str().is_some_and(|c| !c.is_empty()),
        "expected before_create AI hook to mutate category: {exp}"
    );

    // Wait for async after_create AI hook to create a digest record
    let mut digest_created = false;
    for _ in 0..40 {
        let (_, digests) = send(&app, Method::GET, "/v1/digests", Some(&token), None).await;
        if digests["results"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty())
        {
            digest_created = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        digest_created,
        "expected after_create AI hook to create a digest record"
    );

    // 3) Synchronous Custom Action with transport="ai"
    let (st, act) = send(
        &app,
        Method::POST,
        "/v1/actions",
        Some(&token),
        Some(json!({
            "id": "expenses-explain",
            "name": "explain",
            "scope": "collection",
            "collection": "expenses",
            "execution_mode": "sync",
            "transport": "ai",
            "allow_cel": "actor.is_authenticated == true",
            "ai_config": {
                "prompt": "Explain expense policy for {{input.topic}}",
                "tier": "fast",
                "mode": "output",
                "schema": {
                    "type": "object",
                    "properties": {
                        "summary": { "type": "string" }
                    },
                    "required": ["summary"]
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ai action create: {act}");

    let (st, res) = send(
        &app,
        Method::POST,
        "/v1/expenses:explain",
        Some(&token),
        Some(json!({ "topic": "travel meals" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ai action invoke: {res}");
    assert!(
        res["summary"].as_str().is_some() || res["data"]["summary"].as_str().is_some(),
        "expected structured AI action output: {res}"
    );
}

#[tokio::test]
async fn proposal_lifecycle_hooks_fire_on_create_and_decide() {
    let (hub, app, admin_token) = setup_hub();
    let store = &hub.store;

    // Create an agent whose writes > 100 stage a Proposal
    let agent = store
        .create_app_with_kind(
            Some("expense-bot"),
            "Expense Bot",
            vec!["expenses:read".into(), "expenses:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = store.issue_app_token(&agent.id).unwrap().token;

    // Create a pull worker to observe proposal hooks
    let (st, w) = send(
        &app,
        Method::POST,
        "/v1/workers",
        Some(&admin_token),
        Some(json!({ "id": "notifier", "display_name": "Notifier" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let worker_token = w["token"].as_str().unwrap().to_string();

    // Register after_proposal_create and after_proposal_decide hooks on `proposals`
    let (st, h1) = send(
        &app,
        Method::POST,
        "/v1/hooks",
        Some(&admin_token),
        Some(json!({
            "id": "on-prop-create",
            "collection": "proposals",
            "event": "after_proposal_create",
            "transport": "pull",
            "worker_id": "notifier"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "h1: {h1}");

    let (st, h2) = send(
        &app,
        Method::POST,
        "/v1/hooks",
        Some(&admin_token),
        Some(json!({
            "id": "on-prop-decide",
            "collection": "proposals",
            "event": "after_proposal_decide",
            "transport": "pull",
            "worker_id": "notifier"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "h2: {h2}");

    // Agent attempts a high-value expense -> 202 Proposal created -> fires after_proposal_create
    let (st, op) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&agent_tok),
        Some(json!({ "description": "Conference flight", "amount": 550.0 })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "agent write: {op}");
    let proposal_path = op["metadata"]["proposal"].as_str().unwrap().to_string();
    let proposal_id = proposal_path.strip_prefix("proposals/").unwrap();

    // Worker polls the after_proposal_create invocation
    let (st, lease) = send(
        &app,
        Method::POST,
        "/v1/workers/notifier:poll",
        Some(&worker_token),
        Some(json!({ "max_items": 5, "wait_ms": 100 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll 1: {lease}");
    let invs = lease["invocations"].as_array().unwrap();
    assert_eq!(
        invs.len(),
        1,
        "expected after_proposal_create invocation: {lease}"
    );
    assert_eq!(invs[0]["kind"], "after_proposal_create");
    assert_eq!(invs[0]["proposal"]["id"], proposal_id);

    // Admin approves the proposal -> fires after_proposal_decide
    let (st, approved) = send(
        &app,
        Method::POST,
        &format!("/v1/proposals/{proposal_id}:approve"),
        Some(&admin_token),
        Some(json!({ "note": "Looks good" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "approve: {approved}");

    let (st, lease2) = send(
        &app,
        Method::POST,
        "/v1/workers/notifier:poll",
        Some(&worker_token),
        Some(json!({ "max_items": 5, "wait_ms": 100 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "poll 2: {lease2}");
    let invs2 = lease2["invocations"].as_array().unwrap();
    assert_eq!(
        invs2.len(),
        1,
        "expected after_proposal_decide invocation: {lease2}"
    );
    assert_eq!(invs2[0]["kind"], "after_proposal_decide");
    assert_eq!(invs2[0]["proposal"]["status"], "approved");
}

#[tokio::test]
async fn multiturn_ai_generate_and_openai_compatible_proxy() {
    let (hub, app, admin_token) = setup_hub();
    let store = &hub.store;

    // Create an agent with `ai:use` scope and another WITHOUT `ai:use`
    let ai_agent = store
        .create_app_with_kind(
            Some("ai-bot"),
            "AI Bot",
            vec!["ai:use".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let ai_agent_tok = store.issue_app_token(&ai_agent.id).unwrap().token;

    let no_ai_agent = store
        .create_app_with_kind(
            Some("plain-bot"),
            "Plain Bot",
            vec!["expenses:read".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let no_ai_tok = store.issue_app_token(&no_ai_agent.id).unwrap().token;

    // 1) Multi-turn + forced tool_choice on /v1/ai:generate
    let (st, gen_res) = send(
        &app,
        Method::POST,
        "/v1/ai:generate",
        Some(&ai_agent_tok),
        Some(json!({
            "tier": "fast",
            "messages": [
                { "role": "system", "content": "You are a helpful assistant." },
                { "role": "user", "content": "Look up expense ex1." }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "get_expense",
                    "description": "Fetch an expense",
                    "parameters": {
                        "type": "object",
                        "properties": { "id": { "type": "string" } },
                        "required": ["id"]
                    }
                }
            }],
            "tool_choice": { "type": "function", "function": { "name": "get_expense" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ai:generate tool call: {gen_res}");
    assert_eq!(gen_res["finish_reason"], "tool_calls");
    assert_eq!(gen_res["tool_calls"][0]["function"]["name"], "get_expense");

    // 2) OpenAI proxy: GET /v1/ai/openai/v1/models
    let (st, models) = send(
        &app,
        Method::GET,
        "/v1/ai/openai/v1/models",
        Some(&ai_agent_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "openai models: {models}");
    assert_eq!(models["object"], "list");
    assert!(!models["data"].as_array().unwrap().is_empty());

    // 3) OpenAI proxy: POST /v1/ai/openai/v1/chat/completions (non-streaming)
    let (st, chat) = send(
        &app,
        Method::POST,
        "/v1/ai/openai/v1/chat/completions",
        Some(&ai_agent_tok),
        Some(json!({
            "model": "smart",
            "messages": [
                { "role": "user", "content": "Hello Homestead proxy!" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "openai chat: {chat}");
    assert_eq!(chat["object"], "chat.completion");
    assert_eq!(chat["choices"][0]["message"]["role"], "assistant");
    assert!(chat["choices"][0]["message"]["content"].as_str().is_some());
    assert_eq!(chat["homestead"]["tier"], "smart");

    // 4) OpenAI proxy: POST /v1/ai/openai/v1/chat/completions (streaming SSE)
    let (st, sse_body) = send_raw(
        &app,
        Method::POST,
        "/v1/ai/openai/v1/chat/completions",
        Some(&ai_agent_tok),
        Some(json!({
            "model": "fast",
            "stream": true,
            "messages": [
                { "role": "user", "content": "Stream hello" }
            ]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "openai stream: {sse_body}");
    assert!(sse_body.contains("chat.completion.chunk"), "sse: {sse_body}");
    assert!(sse_body.contains("[DONE]"), "sse: {sse_body}");

    // 5) Scope enforcement: agent without `ai:use` gets 403 OpenAI error
    let (st, denied) = send(
        &app,
        Method::POST,
        "/v1/ai/openai/v1/chat/completions",
        Some(&no_ai_tok),
        Some(json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "Should fail" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "expected 403: {denied}");
    assert!(denied["error"]["message"].as_str().is_some());

    // Admin can also call the proxy
    let (st, _) = send(
        &app,
        Method::POST,
        "/v1/ai/openai/v1/chat/completions",
        Some(&admin_token),
        Some(json!({
            "model": "fast",
            "messages": [{ "role": "user", "content": "Admin call" }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn manifest_roundtrip_schedules_and_ai_hooks_actions() {
    let store = Store::open_in_memory().unwrap();
    let yaml = r#"
api_version: homestead/v1
blueprint:
  id: proactive-demo
  name: Proactive Demo
collections:
  notes:
    type_name: note
    id_prefix: nt
    fields:
      - name: title
        kind: string
        required: true
      - name: tag
        kind: string
hooks:
  auto-tag:
    collection: notes
    event: before_create
    mutates_fields: [tag]
    ai:
      prompt: "Tag note: {{record.title}}"
      tier: fast
      mode: mutate
actions:
  summarize:
    name: summarize
    scope: collection
    collection: notes
    ai:
      prompt: "Summarize notes"
      tier: smart
      mode: output
schedules:
  morning-note:
    display_name: Morning Note
    cron: "0 8 * * *"
    ai:
      prompt: "Create a morning checklist"
      tier: fast
      mode: propose
      target_collection: notes
"#;
    let manifest = parse_manifest(yaml).unwrap();
    let opts = PlanOptions::default();
    let plan = store.plan_blueprint(&manifest, &opts).unwrap();
    assert!(!plan.items.is_empty());

    store.apply_blueprint(&manifest, &opts, "test").unwrap();

    // Verify resources exist
    let h = store.get_hook("auto-tag").unwrap();
    assert_eq!(h.transport, homestead_core::TransportKind::Ai);
    assert_eq!(h.ai_config.as_ref().unwrap().tier.as_deref(), Some("fast"));

    let a = store.get_action("summarize").unwrap();
    assert_eq!(a.transport, homestead_core::TransportKind::Ai);

    let s = store.get_schedule("morning-note").unwrap();
    assert_eq!(s.cron_expr, "0 8 * * *");
    assert_eq!(s.target_kind, homestead_core::ScheduleTargetKind::Ai);

    // Export and verify round-trip contains schedules & ai configs
    let exported = store.export_manifest(Some("proactive-demo"), false).unwrap();
    assert!(exported.hooks.contains_key("auto-tag"));
    assert!(exported.hooks["auto-tag"].ai.is_some());
    assert!(exported.actions.contains_key("summarize"));
    assert!(exported.actions["summarize"].ai.is_some());
    assert!(exported.schedules.contains_key("morning-note"));
    assert_eq!(exported.schedules["morning-note"].cron_expr, "0 8 * * *");

    // Delete blueprint with prune removes schedule, hook, action
    store.delete_blueprint("proactive-demo", true, true).unwrap();
    assert!(store.get_schedule("morning-note").is_err());
    assert!(store.get_hook("auto-tag").is_err());
    assert!(store.get_action("summarize").is_err());
}

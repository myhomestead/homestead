use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::Engine;
use homestead_core::{
    ActionScope, Collection, CollectionPolicy, CreateActionInput, CreateHookInput, ExecutionMode,
    Field, FieldPolicy, HookEvent, Kind, Store, TokenMode, TransportKind, VerbPolicy,
};
use homestead_server::{router, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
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

async fn mcp_call(app: &axum::Router, token: &str, method: &str, params: Value) -> Value {
    let (status, body) = send(
        app,
        Method::POST,
        "/mcp",
        Some(token),
        Some(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "mcp {method} failed: {body}");
    body
}

fn tool_text_json(resp: &Value) -> (Value, bool) {
    let is_error = resp["result"]["isError"].as_bool().unwrap_or(false);
    let text = resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let parsed = serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }));
    (parsed, is_error)
}

#[tokio::test]
async fn oauth_propose_scopes_stage_proposal_over_mcp_and_rest() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    let mut fields_policy = std::collections::BTreeMap::new();
    fields_policy.insert(
        "secret".to_string(),
        FieldPolicy {
            read: Some("!actor.is_agent".into()),
            write: Some("!actor.is_agent".into()),
            require_proposal: None,
        },
    );
    store
        .register_collection(
            &Collection {
                name: "expenses".into(),
                parent: None,
                type_name: "expense".into(),
                id_prefix: "ex".into(),
                description: "Team expenses".into(),
                fields: vec![
                    Field::new("merchant", Kind::string()),
                    Field::new("secret", Kind::string()),
                ],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    create: Some(VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    update: None,
                    delete: None,
                    approve: None,
                    fields: fields_policy,
                }),
            },
            &su.path,
        )
        .unwrap();

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // Register OAuth client and approve with `propose: ["expenses"]`
    let (st, reg) = send(
        &app,
        Method::POST,
        "/oauth/register",
        None,
        Some(json!({
            "client_name": "Propose Assistant",
            "redirect_uris": ["http://127.0.0.1:9911/cb"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg}");
    let client_id = reg["client_id"].as_str().unwrap();

    let verifier = "v".repeat(48);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let auth_uri = format!(
        "/oauth/authorize?client_id={client_id}&redirect_uri=http%3A%2F%2F127.0.0.1%3A9911%2Fcb&response_type=code&code_challenge={challenge}&code_challenge_method=S256&scope=build"
    );
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(&auth_uri)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FOUND);
    let loc = resp.headers().get(header::LOCATION).unwrap().to_str().unwrap();
    let req_id = loc.rsplit('/').next().unwrap();

    let (st, approved) = send(
        &app,
        Method::POST,
        &format!("/v1/oauth-requests/{req_id}:approve"),
        Some(&su_tok),
        Some(json!({
            "read": [],
            "propose": ["expenses"],
            "write": [],
            "blobs_read": false,
            "include_builder": false,
            "read_seconds": null
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    let redirect = approved["redirect_uri"].as_str().unwrap();
    let code = redirect
        .split("code=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();

    let token_req = Request::builder()
        .method(Method::POST)
        .uri("/oauth/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=http%3A%2F%2F127.0.0.1%3A9911%2Fcb&code_verifier={verifier}"
        )))
        .unwrap();
    let tok_resp = app.clone().oneshot(token_req).await.unwrap();
    assert_eq!(tok_resp.status(), StatusCode::OK);
    let tok_json: Value =
        serde_json::from_slice(&tok_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let access_token = tok_json["access_token"].as_str().unwrap();

    // Verify agent-connections lists propose_scopes
    let (st, conns) = send(&app, Method::GET, "/v1/agent-connections", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        conns["results"][0]["propose_scopes"],
        json!(["expenses:propose"])
    );

    // Calling create_record via MCP stages a Proposal (pending Operation done=false)
    let res = mcp_call(
        &app,
        access_token,
        "tools/call",
        json!({
            "name": "create_record",
            "arguments": {
                "collection": "expenses",
                "body": { "merchant": "Blue Bottle" }
            }
        }),
    )
    .await;
    let (op, is_err) = tool_text_json(&res);
    assert!(!is_err, "unexpected tool error: {op}");
    assert_eq!(op["done"], json!(false), "expected pending operation: {op}");
    assert!(op["metadata"]["proposal"]
        .as_str()
        .unwrap()
        .starts_with("proposals/"));

    // Verify describe_homestead reports access="propose", can_propose=true, actor info
    let desc_res = mcp_call(
        &app,
        access_token,
        "tools/call",
        json!({ "name": "describe_homestead", "arguments": {} }),
    )
    .await;
    let (desc, is_err) = tool_text_json(&desc_res);
    assert!(!is_err, "{desc}");
    let exp_perm = desc["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["collection"] == "expenses")
        .unwrap();
    assert_eq!(exp_perm["access"], json!("propose"));
    assert_eq!(exp_perm["can_propose"], json!(true));
    assert_eq!(exp_perm["can_write"], json!(false));
    assert_eq!(exp_perm["has_proposal_rules"], json!(true));
    assert_eq!(desc["actor"]["is_agent"], json!(true));
}

#[tokio::test]
async fn agent_self_explain_and_mcp_tool_filtering() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();

    store
        .register_collection(
            &Collection {
                name: "tasks".into(),
                parent: None,
                type_name: "task".into(),
                id_prefix: "tk".into(),
                description: "Tasks".into(),
                fields: vec![Field::new("title", Kind::string())],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    create: Some(VerbPolicy {
                        allow: Some("true".into()),
                        require_proposal: Some("actor.is_agent".into()),
                        ..Default::default()
                    }),
                    update: None,
                    delete: None,
                    approve: None,
                    fields: Default::default(),
                }),
            },
            &su.path,
        )
        .unwrap();

    // Register a worker + before_create hook + two actions (one agent-allowed, one human-only)
    let worker = store
        .create_worker(homestead_core::CreateWorkerInput {
            id: Some("w1".into()),
            display_name: "Worker".into(),
            description: String::new(),
            metadata: None,
        })
        .unwrap();
    store
        .create_hook(CreateHookInput {
            id: Some("h-task-check".into()),
            display_name: "Task Check".into(),
            description: String::new(),
            collection: "tasks".into(),
            event: HookEvent::BeforeCreate,
            priority: 10,
            enabled: true,
            filter_cel: None,
            transport: TransportKind::Pull,
            worker_id: Some(worker.worker.id.clone()),
            http_url: None,
            http_secret: None,
            http_headers: Default::default(),
            ai_config: None,
            timeout_ms: None,
            failure_policy: homestead_core::FailurePolicy::FailClosed,
            max_attempts: 5,
            recheck_on_approval: false,
            token_mode: TokenMode::None,
            token_scopes: vec![],
            allow_self_trigger: false,
            mutates_fields: vec![],
            can_require_proposal: false,
        })
        .unwrap();
    store
        .create_action(CreateActionInput {
            id: Some("tasks-triage".into()),
            name: "triage".into(),
            scope: ActionScope::Collection,
            collection: Some("tasks".into()),
            display_name: "Triage".into(),
            description: "Triage tasks".into(),
            enabled: true,
            execution_mode: ExecutionMode::Sync,
            input_schema: Some(json!({"type": "object", "properties": {}})),
            output_schema: Some(json!({"type": "object"})),
            transport: TransportKind::Pull,
            worker_id: Some(worker.worker.id.clone()),
            http_url: None,
            http_secret: None,
            http_headers: Default::default(),
            ai_config: None,
            timeout_ms: None,
            max_attempts: 3,
            allow_cel: "actor.is_authenticated == true".into(),
            require_proposal_cel: None,
            expose_mcp: true,
            token_mode: TokenMode::None,
            token_scopes: vec![],
        })
        .unwrap();
    store
        .create_action(CreateActionInput {
            id: Some("tasks-nuke".into()),
            name: "nuke".into(),
            scope: ActionScope::Collection,
            collection: Some("tasks".into()),
            display_name: "Nuke".into(),
            description: "Human-only nuke".into(),
            enabled: true,
            execution_mode: ExecutionMode::Sync,
            input_schema: Some(json!({"type": "object", "properties": {}})),
            output_schema: Some(json!({"type": "object"})),
            transport: TransportKind::Pull,
            worker_id: Some(worker.worker.id.clone()),
            http_url: None,
            http_secret: None,
            http_headers: Default::default(),
            ai_config: None,
            timeout_ms: None,
            max_attempts: 3,
            allow_cel: "!actor.is_agent".into(),
            require_proposal_cel: None,
            expose_mcp: true,
            token_mode: TokenMode::None,
            token_scopes: vec![],
        })
        .unwrap();

    // Create a read-only agent token
    let readonly = store
        .create_app_with_kind(
            Some("reader-bot"),
            "Reader Bot",
            vec!["tasks:read".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let readonly_tok = store.issue_app_token(&readonly.id).unwrap().token;

    // Create a write-scoped agent token
    let writer = store
        .create_app_with_kind(
            Some("writer-bot"),
            "Writer Bot",
            vec!["tasks:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let writer_tok = store.issue_app_token(&writer.id).unwrap().token;

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // 1. MCP initialize returns enriched instructions mentioning proposals & explain_policy
    let init = mcp_call(
        &app,
        &readonly_tok,
        "initialize",
        json!({ "protocolVersion": "2025-06-18" }),
    )
    .await;
    let instructions = init["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("propose_changes"));
    assert!(instructions.contains("explain_policy"));

    // 2. Read-only agent tools/list hides schema mutations, record mutations, read_blob, grants, and human-only action
    let list_ro = mcp_call(&app, &readonly_tok, "tools/list", json!({})).await;
    let names_ro: Vec<&str> = list_ro["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(names_ro.contains(&"list_records"));
    assert!(names_ro.contains(&"explain_policy"));
    assert!(names_ro.contains(&"action_tasks_triage"));
    assert!(
        !names_ro.contains(&"action_tasks_nuke"),
        "human-only action must be hidden"
    );
    assert!(
        !names_ro.contains(&"create_schema"),
        "admin schema tool must be hidden"
    );
    assert!(
        !names_ro.contains(&"create_record"),
        "write tool must be hidden for read-only agent"
    );
    assert!(
        !names_ro.contains(&"read_blob"),
        "blob tool must be hidden without blobs:read"
    );
    assert!(
        !names_ro.contains(&"create_grant"),
        "grant tool must be hidden without grants:manage"
    );

    // 3. Writer agent self-explains over MCP (omitting actor) and sees require_proposal + matched_hooks
    let exp_mcp = mcp_call(
        &app,
        &writer_tok,
        "tools/call",
        json!({
            "name": "explain_policy",
            "arguments": {
                "verb": "create",
                "resource": "tasks",
                "input": { "title": "Draft" }
            }
        }),
    )
    .await;
    let (exp, is_err) = tool_text_json(&exp_mcp);
    assert!(!is_err, "{exp}");
    assert_eq!(exp["decision"], json!("require_proposal"), "{exp}");
    assert_eq!(exp["matched_hooks"].as_array().unwrap().len(), 1);
    assert_eq!(exp["matched_hooks"][0]["id"], json!("h-task-check"));

    // 4. Writer agent self-explains over REST POST /v1/policies:explain
    let (st, rest_exp) = send(
        &app,
        Method::POST,
        "/v1/policies:explain",
        Some(&writer_tok),
        Some(json!({
            "verb": "create",
            "resource": "tasks",
            "input": { "title": "Draft" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rest_exp}");
    assert_eq!(rest_exp["decision"], json!("require_proposal"));

    // 5. Non-admin agent CANNOT explain a different actor
    let (st, denied) = send(
        &app,
        Method::POST,
        "/v1/policies:explain",
        Some(&writer_tok),
        Some(json!({
            "actor": "apps/reader-bot",
            "verb": "read",
            "resource": "tasks"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{denied}");
}

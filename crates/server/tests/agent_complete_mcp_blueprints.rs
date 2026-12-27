use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use homestead_core::Store;
use homestead_server::{router, Config, Hub};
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
async fn blueprint_propose_mcp_prompts_agent_groups_cel_and_llms_txt() {
    let store = Store::open_in_memory().unwrap();
    let _su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    // Coding agent with schema:propose (can plan and propose blueprints, never directly apply)
    let builder = store
        .create_app_with_kind(
            Some("coding-agent"),
            "Coding Agent",
            vec!["schema:propose".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let builder_tok = store.issue_app_token(&builder.id).unwrap().token;

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    let blueprint_yaml = r#"
api_version: homestead/v1
blueprint:
  id: finance-ops
  name: Finance Ops
  version: 0.1.0
  description: Finance workflow with declarative MCP prompts and group-scoped agent
groups:
  finance:
    display_name: Finance Team
collections:
  invoices:
    type_name: invoice
    prefix: in
    description: Team invoices
    fields:
      - { name: vendor, kind: string, required: true }
      - { name: amount, kind: number, required: true }
      - { name: private_note, kind: string }
    policy:
      default_posture: owner_and_grants
      update:
        require_proposal: "actor.is_agent && next.amount > 500"
      fields:
        private_note:
          read: "!actor.is_agent"
agents:
  finance-bot:
    display_name: Finance Bot
    scopes:
      - invoices:write
      - blobs:read
      - blobs:write
    groups:
      - finance
    cel_constraint: 'record.owner == "groups/finance" || next.owner == "groups/finance"'
mcp_prompts:
  triage-invoice:
    description: Review and categorize a submitted invoice
    arguments:
      - name: vendor
        description: Vendor name
        required: true
      - name: notes
        required: false
    template: "Triage invoice from {{vendor}}. Extra context: {{notes}}"
"#;

    // 1. Coding agent CANNOT call POST /v1/blueprints:apply directly
    let (st, _) = send(
        &app,
        Method::POST,
        "/v1/blueprints:apply",
        Some(&builder_tok),
        Some(json!({ "manifest": blueprint_yaml })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 2. Coding agent CAN dry-run plan via MCP `plan_blueprint`
    let plan_resp = mcp_call(
        &app,
        &builder_tok,
        "tools/call",
        json!({
            "name": "plan_blueprint",
            "arguments": { "manifest": blueprint_yaml }
        }),
    )
    .await;
    let (plan, is_err) = tool_text_json(&plan_resp);
    assert!(!is_err, "{plan}");
    assert!(plan["conflicts"].as_array().unwrap().is_empty());
    assert!(plan["items"].as_array().unwrap().len() >= 4);

    // 3. Coding agent proposes the blueprint via MCP `propose_blueprint`
    let prop_resp = mcp_call(
        &app,
        &builder_tok,
        "tools/call",
        json!({
            "name": "propose_blueprint",
            "arguments": {
                "title": "Install finance-ops blueprint",
                "reason": "Set up invoices, finance group, and triage prompt",
                "manifest": blueprint_yaml
            }
        }),
    )
    .await;
    let (op, is_err) = tool_text_json(&prop_resp);
    assert!(!is_err, "{op}");
    assert_eq!(op["done"], json!(false));
    let proposal_path = op["metadata"]["proposal"].as_str().unwrap();

    // 4. Coding agent CANNOT approve its own blueprint proposal
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/{proposal_path}:approve"),
        Some(&builder_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 5. Human superuser approves the proposal -> blueprint applies!
    let (st, approved) = send(
        &app,
        Method::POST,
        &format!("/v1/{proposal_path}:approve"),
        Some(&su_tok),
        Some(json!({ "note": "Looks good!" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["operation"]["done"], json!(true));
    // Verify newly minted credentials had their secret `token` stripped from Operation.response
    let creds = approved["operation"]["response"]["minted_credentials"]
        .as_array()
        .unwrap();
    assert_eq!(creds.len(), 1);
    assert!(
        creds[0].get("token").is_none(),
        "raw token must not leak into operation response: {}",
        creds[0]
    );

    // 6. Verify MCP `prompts/list` and `prompts/get` serve the blueprint's declarative prompt
    let init = mcp_call(
        &app,
        &su_tok,
        "initialize",
        json!({ "protocolVersion": "2025-06-18" }),
    )
    .await;
    assert_eq!(init["result"]["capabilities"]["prompts"]["listChanged"], json!(true));

    let prompts = mcp_call(&app, &su_tok, "prompts/list", json!({})).await;
    let prompt_list = prompts["result"]["prompts"].as_array().unwrap();
    assert_eq!(prompt_list.len(), 1);
    assert_eq!(prompt_list[0]["name"], json!("triage-invoice"));

    let rendered = mcp_call(
        &app,
        &su_tok,
        "prompts/get",
        json!({
            "name": "triage-invoice",
            "arguments": { "vendor": "Acme Corp", "notes": "urgent" }
        }),
    )
    .await;
    assert_eq!(
        rendered["result"]["messages"][0]["content"]["text"],
        json!("Triage invoice from Acme Corp. Extra context: urgent")
    );

    // Missing required argument returns JSON-RPC error
    let missing = mcp_call(
        &app,
        &su_tok,
        "prompts/get",
        json!({ "name": "triage-invoice", "arguments": {} }),
    )
    .await;
    assert!(missing.get("error").is_some(), "{missing}");

    // 7. Verify finance-bot was added to groups/finance and export round-trips mcp_prompts + groups
    let (st, members) = send(
        &app,
        Method::GET,
        "/v1/groups/finance/members",
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(members["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["member"] == "apps/finance-bot"));

    let (st, exported) = send(
        &app,
        Method::GET,
        "/v1/blueprints:export?format=json",
        Some(&su_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{exported}");
    assert!(exported["mcp_prompts"]["triage-invoice"].is_object());
    assert_eq!(
        exported["agents"]["finance-bot"]["groups"],
        json!(["finance"])
    );

    // 8. Dynamic GET /llms.txt hides private collections anonymously, shows full context when authenticated
    let anon_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/llms.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(anon_resp.status(), StatusCode::OK);
    let anon_text = String::from_utf8(
        anon_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(!anon_text.contains("### `invoices`"));

    let auth_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/llms.txt")
                .header(header::AUTHORIZATION, format!("Bearer {su_tok}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_resp.status(), StatusCode::OK);
    let auth_text = String::from_utf8(
        auth_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(auth_text.contains("### `invoices`"));
    assert!(auth_text.contains("`triage-invoice`"));
}

#[tokio::test]
async fn mcp_blobs_links_revisions_batch_get_dry_run_and_attenuate_token() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    let mut field_pol = std::collections::BTreeMap::new();
    field_pol.insert(
        "secret".into(),
        homestead_core::FieldPolicy {
            read: Some("!actor.is_agent".into()),
            write: Some("!actor.is_agent".into()),
            require_proposal: None,
        },
    );
    store
        .register_collection(
            &homestead_core::Collection {
                name: "notes".into(),
                parent: None,
                type_name: "note".into(),
                id_prefix: "nt".into(),
                description: "Notes".into(),
                fields: vec![
                    homestead_core::Field::new("title", homestead_core::Kind::string()),
                    homestead_core::Field::new("secret", homestead_core::Kind::string()),
                ],
                policy: Some(homestead_core::CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(homestead_core::VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    create: Some(homestead_core::VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    update: Some(homestead_core::VerbPolicy {
                        allow: Some("true".into()),
                        ..Default::default()
                    }),
                    delete: Some(homestead_core::VerbPolicy {
                        allow: Some("true".into()),
                        require_proposal: Some("actor.is_agent".into()),
                        ..Default::default()
                    }),
                    approve: None,
                    fields: field_pol,
                }),
            },
            &su.path,
        )
        .unwrap();

    // Seed two records (one with a secret field)
    let r1 = store
        .create_as(
            "notes",
            Some("n1"),
            json!({ "title": "First", "secret": "classified-1" }),
            &su.path,
            None,
        )
        .unwrap();
    let r2 = store
        .create_as(
            "notes",
            Some("n2"),
            json!({ "title": "Second", "secret": "classified-2" }),
            &su.path,
            None,
        )
        .unwrap();
    // Create a second revision on n1
    store
        .update_by_path(&r1.path(), json!({ "title": "First v2" }), None, &su.path)
        .unwrap();

    // Create an agent with notes:write, blobs:read, blobs:write
    let bot = store
        .create_app_with_kind(
            Some("worker-agent"),
            "Worker Agent",
            vec!["notes:write".into(), "blobs:read".into(), "blobs:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let bot_tok = store.issue_app_token(&bot.id).unwrap().token;

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // 1. upload_blob + list_blobs + inspect_blob
    let up = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "upload_blob",
            "arguments": {
                "content_type": "text/plain",
                "text": "Invoice #42 Total: $199.00"
            }
        }),
    )
    .await;
    let (blob, is_err) = tool_text_json(&up);
    assert!(!is_err, "{blob}");
    let blob_path = blob["path"].as_str().unwrap();

    let listed = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({ "name": "list_blobs", "arguments": {} }),
    )
    .await;
    let (blobs_val, is_err) = tool_text_json(&listed);
    assert!(!is_err, "{blobs_val}");
    assert_eq!(blobs_val["results"].as_array().unwrap().len(), 1);

    let inspected = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({ "name": "inspect_blob", "arguments": { "blob": blob_path } }),
    )
    .await;
    let (derived, is_err) = tool_text_json(&inspected);
    assert!(!is_err, "{derived}");
    assert!(derived["extracted_text"]
        .as_str()
        .unwrap()
        .contains("Invoice #42"));

    // 2. batch_get enforces redaction and separates missing paths
    let bg = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "batch_get",
            "arguments": { "paths": [r1.path(), r2.path(), "notes/does-not-exist"] }
        }),
    )
    .await;
    let (bg_val, is_err) = tool_text_json(&bg);
    assert!(!is_err, "{bg_val}");
    assert_eq!(bg_val["results"].as_array().unwrap().len(), 2);
    assert_eq!(bg_val["missing"], json!(["notes/does-not-exist"]));
    for rec in bg_val["results"].as_array().unwrap() {
        assert!(rec.get("secret").is_none(), "secret must be redacted: {rec}");
    }

    // 3. list_revisions redacts secret field across historical snapshots
    let revs = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({ "name": "list_revisions", "arguments": { "path": r1.path() } }),
    )
    .await;
    let (revs_val, is_err) = tool_text_json(&revs);
    assert!(!is_err, "{revs_val}");
    assert!(revs_val["results"].as_array().unwrap().len() >= 2);
    for rev in revs_val["results"].as_array().unwrap() {
        if let Some(snap) = rev.get("snapshot") {
            assert!(snap.get("secret").is_none(), "revision snapshot leaked secret: {snap}");
        }
    }

    // 4. create_link + delete_link
    let lk = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "create_link",
            "arguments": {
                "from_path": r1.path(),
                "relation": "related_to",
                "to_path": r2.path()
            }
        }),
    )
    .await;
    let (lk_val, is_err) = tool_text_json(&lk);
    assert!(!is_err, "{lk_val}");

    let dlk = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "delete_link",
            "arguments": {
                "from_path": r1.path(),
                "relation": "related_to",
                "to_path": r2.path()
            }
        }),
    )
    .await;
    let (dlk_val, is_err) = tool_text_json(&dlk);
    assert!(!is_err, "{dlk_val}");

    // 5. dry_run: true on delete_record previews require_proposal WITHOUT creating a proposal
    let dry = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "delete_record",
            "arguments": { "path": r1.path(), "dry_run": true }
        }),
    )
    .await;
    let (dry_val, is_err) = tool_text_json(&dry);
    assert!(!is_err, "{dry_val}");
    assert_eq!(dry_val["dry_run"], json!(true));
    assert_eq!(dry_val["decision"], json!("require_proposal"));
    // Verify no proposal was created by dry_run
    let (st, props) = send(&app, Method::GET, "/v1/proposals", Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(props["results"].as_array().unwrap().is_empty());

    // 6. attenuate_token over MCP mints strictly narrower read-only subagent token
    let att = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({
            "name": "attenuate_token",
            "arguments": {
                "scopes": ["notes:read"],
                "ttl_seconds": 300
            }
        }),
    )
    .await;
    let (child, is_err) = tool_text_json(&att);
    assert!(!is_err, "{child}");
    let child_tok = child["token"].as_str().unwrap();

    // Child token can read notes but cannot create_record
    let child_read = mcp_call(
        &app,
        child_tok,
        "tools/call",
        json!({ "name": "get_record", "arguments": { "path": r1.path() } }),
    )
    .await;
    let (_, is_err) = tool_text_json(&child_read);
    assert!(!is_err);

    let child_write = mcp_call(
        &app,
        child_tok,
        "tools/call",
        json!({
            "name": "create_record",
            "arguments": { "collection": "notes", "body": { "title": "Nope" } }
        }),
    )
    .await;
    let (_, is_err) = tool_text_json(&child_write);
    assert!(is_err, "attenuated read-only child must be denied write");

    // 7. undelete_record restores a soft-deleted record
    let (st, _) = send(&app, Method::DELETE, &format!("/v1/{}", r2.path()), Some(&su_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    let undel = mcp_call(
        &app,
        &bot_tok,
        "tools/call",
        json!({ "name": "undelete_record", "arguments": { "path": r2.path() } }),
    )
    .await;
    let (undel_val, is_err) = tool_text_json(&undel);
    assert!(!is_err, "{undel_val}");
    assert_eq!(undel_val["done"], json!(false), "{undel_val}");
    let undel_prop = undel_val["metadata"]["proposal"].as_str().unwrap();
    let (st, undel_approved) = send(
        &app,
        Method::POST,
        &format!("/v1/{undel_prop}:approve"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undel_approved}");
    assert_eq!(
        undel_approved["operation"]["response"]["path"],
        json!(r2.path())
    );
}

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::Engine;
use homestead_core::{
    AddGroupMemberInput, ApprovePolicy, Collection, CollectionPolicy, CreateGroupInput, Field,
    Kind, Store, VerbPolicy,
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

fn create_user_and_token(store: &Store, id: &str, name: &str, actor: &str) -> String {
    store
        .create(
            "users",
            Some(id),
            json!({ "display_name": name }),
            actor,
        )
        .unwrap();
    store
        .start_session(&format!("users/{id}"), None)
        .unwrap()
        .token
}

async fn mint_delegated_agent_token(
    app: &axum::Router,
    user_token: &str,
    client_name: &str,
    propose_colls: Vec<&str>,
    read_colls: Vec<&str>,
) -> String {
    let (st, reg) = send(
        app,
        Method::POST,
        "/oauth/register",
        None,
        Some(json!({
            "client_name": client_name,
            "redirect_uris": ["http://127.0.0.1:9912/cb"]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{reg}");
    let client_id = reg["client_id"].as_str().unwrap();

    let verifier = "v".repeat(48);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(Sha256::digest(verifier.as_bytes()));
    let auth_uri = format!(
        "/oauth/authorize?client_id={client_id}&redirect_uri=http%3A%2F%2F127.0.0.1%3A9912%2Fcb&response_type=code&code_challenge={challenge}&code_challenge_method=S256"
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
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let req_id = loc.rsplit('/').next().unwrap();

    let (st, approved) = send(
        app,
        Method::POST,
        &format!("/v1/oauth-requests/{req_id}:approve"),
        Some(user_token),
        Some(json!({
            "read": read_colls,
            "propose": propose_colls,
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

    let form = format!(
        "grant_type=authorization_code&code={code}&client_id={client_id}&redirect_uri=http%3A%2F%2F127.0.0.1%3A9912%2Fcb&code_verifier={verifier}"
    );
    let token_resp = app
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
    assert_eq!(token_resp.status(), StatusCode::OK);
    let bytes = token_resp.into_body().collect().await.unwrap().to_bytes();
    let tok: Value = serde_json::from_slice(&bytes).unwrap();
    tok["access_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn group_managers_decide_group_proposals_and_option_a_blocks_direct_self_approval() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    let alice_tok = create_user_and_token(&store, "alice", "Alice Manager", &su.path);
    let bob_tok = create_user_and_token(&store, "bob", "Bob Manager", &su.path);
    let carol_tok = create_user_and_token(&store, "carol", "Carol Member", &su.path);
    let outsider_tok = create_user_and_token(&store, "outsider", "Outsider", &su.path);

    // Create tenant group `groups/acme` with Alice & Bob as managers and Carol as a plain member.
    store
        .create_group(CreateGroupInput {
            id: "acme".into(),
            display_name: "Acme Corp".into(),
            description: "Tenant org".into(),
        })
        .unwrap();
    store
        .add_group_member(
            "acme",
            AddGroupMemberInput {
                member: "users/alice".into(),
                role: Some("manager".into()),
                expire_time: None,
            },
        )
        .unwrap();
    store
        .add_group_member(
            "acme",
            AddGroupMemberInput {
                member: "users/bob".into(),
                role: Some("manager".into()),
                expire_time: None,
            },
        )
        .unwrap();
    store
        .add_group_member(
            "acme",
            AddGroupMemberInput {
                member: "users/carol".into(),
                role: Some("member".into()),
                expire_time: None,
            },
        )
        .unwrap();

    // Collection requiring proposals for expenses > 100.
    store
        .register_collection(
            &Collection {
                name: "expenses".into(),
                parent: None,
                type_name: "expense".into(),
                id_prefix: "ex".into(),
                description: "Team expenses".into(),
                fields: vec![
                    Field::new("vendor", Kind::string()),
                    Field::new("amount", Kind::number()),
                ],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(VerbPolicy {
                        allow: Some("'groups/acme' in actor.groups".into()),
                        ..Default::default()
                    }),
                    create: Some(VerbPolicy {
                        allow: Some("'groups/acme' in actor.groups".into()),
                        require_proposal: Some("next.amount > 100".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            },
            &su.path,
        )
        .unwrap();

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // 1. Carol (plain member) submits an expense > 100 on `groups/acme` -> 202 staged proposal.
    let (st, op) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&carol_tok),
        Some(json!({
            "vendor": "CloudHost",
            "amount": 250,
            "owner": "groups/acme"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op}");
    let prop_path = op["metadata"]["proposal"].as_str().unwrap().to_string();

    // 2. Outsider cannot view or list it.
    let (st, out_list) = send(&app, Method::GET, "/v1/proposals", Some(&outsider_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(out_list["results"].as_array().unwrap().len(), 0);
    let (st, _) = send(
        &app,
        Method::GET,
        &format!("/v1/{prop_path}"),
        Some(&outsider_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Carol can view her own proposal, but `?can_decide=true` excludes it and `:approve` returns 403.
    let (st, carol_list) = send(&app, Method::GET, "/v1/proposals", Some(&carol_tok), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(carol_list["results"].as_array().unwrap().len(), 1);
    let (st, carol_decide) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&carol_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(carol_decide["results"].as_array().unwrap().len(), 0);
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:approve"),
        Some(&carol_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // 4. Alice (`groups/acme` manager) sees it in `?can_decide=true` AND in `/v1/changes?collections=proposals`.
    let (st, alice_decide) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(alice_decide["results"].as_array().unwrap().len(), 1);
    assert_eq!(alice_decide["results"][0]["path"], prop_path);

    let (st, alice_changes) = send(
        &app,
        Method::GET,
        "/v1/changes?since=0&collections=proposals",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{alice_changes}");
    assert!(
        alice_changes["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == prop_path),
        "manager should receive proposal change event: {alice_changes}"
    );

    // 5. Alice requests changes -> Carol revises -> Alice cannot escalate inline edit into schema change -> Alice approves & undoes!
    let (st, rc) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:requestChanges"),
        Some(&alice_tok),
        Some(json!({ "note": "Please add invoice vendor detail" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rc}");
    assert_eq!(rc["proposal"]["status"], "needs_revision");

    let (st, rev) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:revise"),
        Some(&carol_tok),
        Some(json!({
            "changes": [{
                "op": "record_create",
                "collection": "expenses",
                "body": { "vendor": "CloudHost Inv #42", "amount": 250, "owner": "groups/acme" }
            }],
            "note": "Added invoice number"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rev}");
    assert_eq!(rev["proposal"]["status"], "pending");

    // Non-superuser inline edit escalation to SchemaCreate must be blocked (403).
    let (st, esc) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:approve"),
        Some(&alice_tok),
        Some(json!({
            "edits": [{
                "op": "schema_create",
                "spec": {
                    "name": "evil",
                    "type_name": "evil",
                    "id_prefix": "ev",
                    "description": "nope",
                    "fields": []
                }
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{esc}");

    // Legitimate approval by group manager Alice succeeds!
    let (st, approved) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:approve"),
        Some(&alice_tok),
        Some(json!({ "note": "Approved by Acme manager" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{approved}");
    assert_eq!(approved["proposal"]["status"], "approved");
    assert_eq!(approved["proposal"]["decided_by"], "users/alice");

    // Alice can undo the approved proposal too!
    let (st, undone) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_path}:undo"),
        Some(&alice_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{undone}");
    assert_eq!(undone["proposal"]["undone_by"], "users/alice");
    assert_eq!(undone["undo"]["deleted"], 1);

    // 6. Option A Direct Self-Approval Guard:
    // Alice (manager) directly submits a shared proposal on `groups/acme`.
    let (st, op_self) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&alice_tok),
        Some(json!({
            "vendor": "Executive Retreat",
            "amount": 900,
            "owner": "groups/acme"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op_self}");
    let self_prop = op_self["metadata"]["proposal"].as_str().unwrap().to_string();

    // Alice sees it in general list, but NOT in `?can_decide=true`, and gets 403 trying to self-approve.
    let (st, alice_self_decide) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&alice_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        !alice_self_decide["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["path"] == self_prop),
        "manager's own direct shared proposal should not appear in can_decide=true"
    );
    let (st, err_self) = send(
        &app,
        Method::POST,
        &format!("/v1/{self_prop}:approve"),
        Some(&alice_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_self}");

    // Bob (second manager of `groups/acme`) DOES see it in `?can_decide=true` and approves it!
    let (st, bob_decide) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&bob_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(bob_decide["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["path"] == self_prop));
    let (st, bob_ok) = send(
        &app,
        Method::POST,
        &format!("/v1/{self_prop}:approve"),
        Some(&bob_tok),
        Some(json!({ "note": "Reviewed by second manager" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{bob_ok}");
    assert_eq!(bob_ok["proposal"]["decided_by"], "users/bob");
    let _ = su_tok;
}

#[tokio::test]
async fn delegated_agent_option_a_default_and_strict_four_eyes_deny_override() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    let alice_tok = create_user_and_token(&store, "alice", "Alice", &su.path);
    let bob_tok = create_user_and_token(&store, "bob", "Bob", &su.path);

    store
        .create_group(CreateGroupInput {
            id: "acme".into(),
            display_name: "Acme".into(),
            description: String::new(),
        })
        .unwrap();
    store
        .add_group_member(
            "acme",
            AddGroupMemberInput {
                member: "users/alice".into(),
                role: Some("manager".into()),
                expire_time: None,
            },
        )
        .unwrap();
    store
        .add_group_member(
            "acme",
            AddGroupMemberInput {
                member: "users/bob".into(),
                role: Some("manager".into()),
                expire_time: None,
            },
        )
        .unwrap();

    store
        .register_collection(
            &Collection {
                name: "expenses".into(),
                parent: None,
                type_name: "expense".into(),
                id_prefix: "ex".into(),
                description: "Expenses".into(),
                fields: vec![
                    Field::new("vendor", Kind::string()),
                    Field::new("amount", Kind::number()),
                ],
                policy: Some(CollectionPolicy {
                    default_posture: Some(homestead_core::DefaultPosture::OwnerAndGrants),
                    read: Some(VerbPolicy {
                        allow: Some("'groups/acme' in actor.groups".into()),
                        ..Default::default()
                    }),
                    create: Some(VerbPolicy {
                        allow: Some("'groups/acme' in actor.groups".into()),
                        require_proposal: Some("actor.is_agent".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
            },
            &su.path,
        )
        .unwrap();

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // Mint a delegated agent token on behalf of `users/alice`.
    let alice_agent_tok = mint_delegated_agent_token(
        &app,
        &alice_tok,
        "Alice Expense Agent",
        vec!["expenses"],
        vec!["expenses"],
    )
    .await;

    // 1. Delegated agent creates a proposal (`proposed_by = apps/...`, `acting_person = users/alice`).
    let (st, op1) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&alice_agent_tok),
        Some(json!({ "vendor": "SaaS Tool", "amount": 500, "owner": "groups/acme" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op1}");
    let prop1 = op1["metadata"]["proposal"].as_str().unwrap().to_string();

    // Hard invariant: agent itself can NEVER approve its own or any proposal.
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop1}:approve"),
        Some(&alice_agent_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Option A default: Alice CAN approve her own delegated agent's proposal!
    let (st, ok1) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop1}:approve"),
        Some(&alice_tok),
        Some(json!({ "note": "Approved my assistant's draft" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok1}");
    assert_eq!(ok1["proposal"]["decided_by"], "users/alice");

    // 2. Opt into strict four-eyes + superuser deny via `policy.approve.deny` on `expenses`.
    let (st, patched) = send(
        &app,
        Method::PATCH,
        "/v1/types/expenses",
        Some(&su_tok),
        Some(json!({
            "policy": {
                "default_posture": "owner_and_grants",
                "read": { "allow": "'groups/acme' in actor.groups" },
                "create": { "allow": "'groups/acme' in actor.groups", "require_proposal": "actor.is_agent" },
                "approve": {
                    "deny": "actor.principal == proposal.acting_person || (actor.is_superuser && next.amount > 1000)"
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");

    // Agent submits a high-value proposal (`amount: 1500`).
    let (st, op2) = send(
        &app,
        Method::POST,
        "/v1/expenses",
        Some(&alice_agent_tok),
        Some(json!({ "vendor": "Big Hardware", "amount": 1500, "owner": "groups/acme" })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op2}");
    let prop2 = op2["metadata"]["proposal"].as_str().unwrap().to_string();

    // Alice (acting_person) is NOW blocked by `approve.deny` (strict four-eyes)!
    let (st, err_alice) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop2}:approve"),
        Some(&alice_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_alice}");

    // Even Superuser is blocked by explicit `approve.deny` when `next.amount > 1000`!
    let (st, err_su) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop2}:approve"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err_su}");

    // Bob (different manager, not superuser, not acting_person) CAN approve it!
    let (st, ok2) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop2}:approve"),
        Some(&bob_tok),
        Some(json!({ "note": "Four-eyes approved by Bob" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok2}");
    assert_eq!(ok2["proposal"]["decided_by"], "users/bob");
}

#[tokio::test]
async fn collection_approve_allow_cel_ref_traversal_approvers_and_blueprint_roundtrip() {
    let store = Store::open_in_memory().unwrap();
    let su = store
        .upsert_superuser("admin@example.com", "password123", Some("Admin"), "test")
        .unwrap();
    let (_, su_issued) = store
        .sign_in_superuser_with_password("admin@example.com", "password123")
        .unwrap();
    let su_tok = su_issued.token;

    let lead_tok = create_user_and_token(&store, "lead", "Eng Lead", &su.path);
    let fin_tok = create_user_and_token(&store, "fin", "Finance Reviewer", &su.path);
    let designated_tok = create_user_and_token(&store, "designated", "Designated Reviewer", &su.path);
    let submitter_tok = create_user_and_token(&store, "submitter", "Submitter", &su.path);
    let random_tok = create_user_and_token(&store, "random", "Random User", &su.path);

    // Apply declarative blueprint defining `departments`, `budgets` (with `policy.approve.allow`), and `groups/finance`.
    let yaml = r#"
api_version: homestead/v1
blueprint:
  id: multi-tenant-budgets
  name: Multi-Tenant Budgets
groups:
  finance:
    display_name: Finance Reviewers
collections:
  departments:
    type_name: department
    id_prefix: dp
    fields:
      - { name: name, kind: string, required: true }
      - { name: manager, kind: string, required: true }
    policy:
      default_posture: owner_and_grants
      read:
        allow: "actor.is_authenticated"
  budgets:
    type_name: budget
    id_prefix: bg
    fields:
      - { name: title, kind: string, required: true }
      - { name: department, kind: string, required: true }
      - { name: amount, kind: number, required: true }
    policy:
      default_posture: owner_and_grants
      read:
        allow: "actor.is_authenticated"
      create:
        allow: "actor.is_authenticated"
        require_proposal: "next.amount >= 500"
      approve:
        allow: "'groups/finance' in actor.groups || actor.principal == next.department.manager || actor.principal in proposal.approvers"
"#;
    let parsed = homestead_core::parse_manifest(yaml).unwrap();
    store
        .apply_blueprint(&parsed, &homestead_core::PlanOptions::default(), &su.path)
        .unwrap();

    // Verify `export_manifest` round-trips `policy.approve` cleanly!
    let exported = store
        .export_manifest(Some("multi-tenant-budgets"), false)
        .unwrap();
    let budgets_manifest = exported.collections.get("budgets").unwrap();
    let exported_approve = budgets_manifest
        .policy
        .as_ref()
        .and_then(|p| p.approve.as_ref())
        .expect("exported manifest must preserve policy.approve");
    assert_eq!(
        exported_approve,
        &ApprovePolicy {
            allow: Some(
                "'groups/finance' in actor.groups || actor.principal == next.department.manager || actor.principal in proposal.approvers"
                    .into()
            ),
            deny: None,
        }
    );

    store
        .add_group_member(
            "finance",
            AddGroupMemberInput {
                member: "users/fin".into(),
                role: Some("member".into()),
                expire_time: None,
            },
        )
        .unwrap();
    store
        .create(
            "departments",
            Some("eng"),
            json!({ "name": "Engineering", "manager": "users/lead", "owner": "household" }),
            &su.path,
        )
        .unwrap();

    let hub = Hub::new(store, test_config()).unwrap();
    let app = router(hub);

    // 1. Submitter creates a budget proposal referencing `departments/eng` -> `users/lead` approves via `next.department.manager`!
    let (st, op1) = send(
        &app,
        Method::POST,
        "/v1/budgets",
        Some(&submitter_tok),
        Some(json!({
            "title": "Q4 GPUs",
            "department": "departments/eng",
            "amount": 2000,
            "owner": "household"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op1}");
    let prop1 = op1["metadata"]["proposal"].as_str().unwrap().to_string();

    // Random user cannot see or approve it.
    let (st, _) = send(&app, Method::GET, &format!("/v1/{prop1}"), Some(&random_tok), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop1}:approve"),
        Some(&random_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // `users/lead` sees it in `?can_decide=true` and approves via `ref` traversal (`next.department.manager`)!
    let (st, lead_q) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&lead_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(lead_q["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["path"] == prop1));

    let (st, ok_lead) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop1}:approve"),
        Some(&lead_tok),
        Some(json!({ "note": "Eng lead approved" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_lead}");
    assert_eq!(ok_lead["proposal"]["decided_by"], "users/lead");

    // 2. Explicit proposal with `approvers: ["users/designated"]` -> `users/designated` approves via `proposal.approvers`,
    //    and `users/fin` also sees it via `'groups/finance' in actor.groups`.
    let (st, op2) = send(
        &app,
        Method::POST,
        "/v1/proposals",
        Some(&submitter_tok),
        Some(json!({
            "title": "Audit Budget",
            "approvers": ["users/designated"],
            "changes": [{
                "op": "record_create",
                "collection": "budgets",
                "body": { "title": "Security Audit", "department": "departments/other", "amount": 800, "owner": "household" }
            }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op2}");
    let prop2 = op2["metadata"]["proposal"].as_str().unwrap().to_string();

    let (st, fin_q) = send(
        &app,
        Method::GET,
        "/v1/proposals?status=pending&can_decide=true",
        Some(&fin_tok),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(fin_q["results"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["path"] == prop2));

    let (st, ok_des) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop2}:approve"),
        Some(&designated_tok),
        Some(json!({ "note": "Designated approver signed off" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_des}");
    assert_eq!(ok_des["proposal"]["approvers"], json!(["users/designated"]));
    assert_eq!(ok_des["proposal"]["decided_by"], "users/designated");

    // 3. Superuser break-glass still approves non-`users/*` proposals even when not matching `approve.allow`,
    //    while private `users/{other}` proposals remain off-limits to superusers!
    let (st, op3) = send(
        &app,
        Method::POST,
        "/v1/budgets",
        Some(&submitter_tok),
        Some(json!({
            "title": "Emergency Spend",
            "department": "departments/other",
            "amount": 900,
            "owner": "household"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op3}");
    let prop3 = op3["metadata"]["proposal"].as_str().unwrap().to_string();

    let (st, ok_su) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop3}:approve"),
        Some(&su_tok),
        Some(json!({ "note": "Superuser break-glass" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ok_su}");

    let (st, op_priv) = send(
        &app,
        Method::POST,
        "/v1/budgets",
        Some(&lead_tok),
        Some(json!({
            "title": "Private Personal Budget",
            "department": "departments/eng",
            "amount": 900,
            "owner": "users/lead"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{op_priv}");
    let prop_priv = op_priv["metadata"]["proposal"].as_str().unwrap().to_string();

    // Superuser cannot approve another user's private `users/lead` proposal!
    let (st, _) = send(
        &app,
        Method::POST,
        &format!("/v1/{prop_priv}:approve"),
        Some(&su_tok),
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

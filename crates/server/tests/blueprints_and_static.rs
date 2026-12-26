//! Integration tests for static app hosting (`--public-dir`, `/_/` Console dual-mount,
//! subdomain & sandboxed Blueprint UIs) and `/v1/blueprints*` AEP endpoints.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use homestead_core::{ids, Store};
use homestead_server::{router, Config, Hub, StaticSiteConfig};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b).unwrap()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, headers, bytes)
}

fn setup_admin_hub() -> (Hub, String) {
    let store = Store::open_in_memory().unwrap();
    let _su = store
        .create_superuser("admin@example.com", "strong-pass-123", Some("Admin"), "test")
        .unwrap();
    let (_, issued) = store
        .sign_in_superuser_with_password("admin@example.com", "strong-pass-123")
        .unwrap();
    let tok = issued.token;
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
    (hub, tok)
}

#[tokio::test]
async fn public_dir_serves_spa_etag_security_and_console_at_underscore() {
    let dir = std::env::temp_dir().join(format!("hs-static-{}", ids::random(8)));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><h1>My App</h1>").unwrap();
    std::fs::write(dir.join("assets/app.js"), "console.log('hi');").unwrap();
    std::fs::write(dir.join(".env"), "SECRET=do-not-leak").unwrap();

    let (hub, _tok) = setup_admin_hub();
    hub.set_public_site(Some(
        StaticSiteConfig::new(&dir)
            .with_spa_fallback(true)
            .with_blueprint_id("my-app"),
    ));
    let app = router(hub);

    // 1. Root serves static index.html
    let (st, hdrs, body) = send(&app, "GET", "/", None, &[], None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("My App"));
    let etag = hdrs.get(header::ETAG).unwrap().to_str().unwrap().to_string();

    // 2. If-None-Match returns 304 Not Modified
    let (st304, _, _) = send(
        &app,
        "GET",
        "/",
        None,
        &[("if-none-match", etag.as_str())],
        None,
    )
    .await;
    assert_eq!(st304, StatusCode::NOT_MODIFIED);

    // 3. SPA client route falls back to index.html, missing file extension returns 404
    let (st_spa, _, body_spa) = send(&app, "GET", "/projects/123", None, &[], None).await;
    assert_eq!(st_spa, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body_spa).contains("My App"));

    let (st_miss, _, _) = send(&app, "GET", "/missing.js", None, &[], None).await;
    assert_eq!(st_miss, StatusCode::NOT_FOUND);

    // 4. Dotfiles and path traversal are rejected
    let (st_env, _, _) = send(&app, "GET", "/.env", None, &[], None).await;
    assert_eq!(st_env, StatusCode::NOT_FOUND);

    let (st_trav, _, _) = send(&app, "GET", "/%2e%2e/etc/passwd", None, &[], None).await;
    assert!(
        st_trav == StatusCode::BAD_REQUEST || st_trav == StatusCode::NOT_FOUND,
        "unexpected traversal status: {st_trav}"
    );

    #[cfg(unix)]
    {
        let outside = std::env::temp_dir().join(format!("hs-outside-{}.txt", ids::random(6)));
        std::fs::write(&outside, "top-secret").unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("escape.txt")).unwrap();
        let (st_sym, _, _) = send(&app, "GET", "/escape.txt", None, &[], None).await;
        assert_eq!(st_sym, StatusCode::NOT_FOUND);
        std::fs::remove_file(&outside).ok();
    }

    // 5. Runtime discovery endpoint /__homestead.json
    let (st_cfg, _, body_cfg) = send(&app, "GET", "/__homestead.json", None, &[], None).await;
    assert_eq!(st_cfg, StatusCode::OK);
    let cfg: Value = serde_json::from_slice(&body_cfg).unwrap();
    assert_eq!(cfg["url"], "http://localhost:8787");
    assert_eq!(cfg["console_url"], "http://localhost:8787/_/");
    assert_eq!(cfg["blueprint"], "my-app");

    // 6. Admin Console remains accessible at /_/ and redirects /_ -> /_/
    let (st_redir, hdrs_r, _) = send(&app, "GET", "/_", None, &[], None).await;
    assert_eq!(st_redir, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(hdrs_r.get(header::LOCATION).unwrap(), "/_/");

    let (st_console, _, body_console) = send(&app, "GET", "/_/", None, &[], None).await;
    assert_eq!(st_console, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body_console).contains("/_/app.js"));

    let (st_js, _, _) = send(&app, "GET", "/_/app.js", None, &[], None).await;
    assert_eq!(st_js, StatusCode::OK);

    // 7. Hashed assets get immutable cache header
    let (st_asset, hdrs_a, _) = send(&app, "GET", "/assets/app.js", None, &[], None).await;
    assert_eq!(st_asset, StatusCode::OK);
    assert_eq!(
        hdrs_a.get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn blueprints_api_plan_apply_export_conflict_and_isolated_blueprint_ui() {
    let site_dir = std::env::temp_dir().join(format!("hs-blueprint-ui-{}", ids::random(8)));
    std::fs::create_dir_all(&site_dir).unwrap();
    std::fs::write(site_dir.join("index.html"), "<h1>CRM Blueprint UI</h1>").unwrap();

    let (hub, admin_tok) = setup_admin_hub();
    // Create an agent token to verify agents cannot call /v1/blueprints*
    let agent = hub
        .store
        .create_app_with_kind(
            Some("bot"),
            "Bot",
            vec!["*:write".into()],
            homestead_core::ClientKind::Agent,
        )
        .unwrap();
    let agent_tok = hub.store.issue_app_token(&agent.id).unwrap().token;

    let app = router(hub);

    let manifest_yaml = r#"
api_version: homestead/v1
blueprint:
  id: mini-crm
  name: Mini CRM
  version: 0.1.0
site:
  dir: ./dist
  mount: app
collections:
  contacts:
    type_name: contact
    prefix: ct
    fields:
      - name: full_name
        kind: string
        required: true
      - name: email
        kind: string
seed:
  contacts:
    - id: ct-ada
      full_name: Ada Lovelace
      email: ada@example.com
"#;

    // 1. Agent is forbidden from calling /v1/blueprints:plan
    let (st_forb, _, _) = send(
        &app,
        "POST",
        "/v1/blueprints:plan",
        Some(&agent_tok),
        &[],
        Some(json!({ "manifest": manifest_yaml })),
    )
    .await;
    assert_eq!(st_forb, StatusCode::FORBIDDEN);

    // 2. Superuser plans & applies blueprint with resolved_site_dir
    let (st_plan, _, body_plan) = send(
        &app,
        "POST",
        "/v1/blueprints:plan",
        Some(&admin_tok),
        &[],
        Some(json!({ "manifest": manifest_yaml })),
    )
    .await;
    assert_eq!(st_plan, StatusCode::OK);
    let plan: Value = serde_json::from_slice(&body_plan).unwrap();
    assert_eq!(plan["blueprint_id"], "mini-crm");
    assert_eq!(plan["conflicts"].as_array().unwrap().len(), 0);

    let (st_apply, _, body_apply) = send(
        &app,
        "POST",
        "/v1/blueprints:apply",
        Some(&admin_tok),
        &[],
        Some(json!({
            "manifest": manifest_yaml,
            "options": {
                "source": "local:mini-crm",
                "resolved_site_dir": site_dir.to_string_lossy()
            }
        })),
    )
    .await;
    assert_eq!(st_apply, StatusCode::OK, "{}", String::from_utf8_lossy(&body_apply));

    // 3. Isolated Blueprint UI serves via subdomain Host header (no sandbox CSP needed, own origin)
    let (st_sub, hdrs_sub, body_sub) = send(
        &app,
        "GET",
        "/",
        None,
        &[("host", "mini-crm.apps.localhost:8787")],
        None,
    )
    .await;
    assert_eq!(st_sub, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body_sub).contains("CRM Blueprint UI"));
    assert!(hdrs_sub.get(header::CONTENT_SECURITY_POLICY).is_none());

    // 4. Path fallback /apps/mini-crm/ serves with strict opaque-origin CSP sandbox
    let (st_path, hdrs_path, body_path) =
        send(&app, "GET", "/apps/mini-crm/", None, &[], None).await;
    assert_eq!(st_path, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body_path).contains("CRM Blueprint UI"));
    let csp = hdrs_path
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("sandbox"));
    assert!(!csp.contains("allow-same-origin"));

    // 5. Export returns YAML containing contacts
    let (st_exp, hdrs_exp, body_exp) = send(
        &app,
        "GET",
        "/v1/blueprints:export?blueprint_id=mini-crm&include_seed=true",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_exp, StatusCode::OK);
    assert!(hdrs_exp
        .get(header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .contains("yaml"));
    let yaml_out = String::from_utf8_lossy(&body_exp);
    assert!(yaml_out.contains("contacts"));
    assert!(yaml_out.contains("ct-ada"));

    // 6. Deleting blueprint without prune keeps contacts; with prune fails because ct-ada exists
    let (st_del_fail, _, _) = send(
        &app,
        "DELETE",
        "/v1/blueprints/mini-crm?prune=true",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_del_fail, StatusCode::CONFLICT);

    let (st_del_ok, _, _) = send(
        &app,
        "DELETE",
        "/v1/blueprints/mini-crm?prune=true&force_delete_data=true",
        Some(&admin_tok),
        &[],
        None,
    )
    .await;
    assert_eq!(st_del_ok, StatusCode::OK);

    // Blueprint UI is immediately unmounted after deletion
    let (st_gone, _, _) = send(&app, "GET", "/apps/mini-crm/", None, &[], None).await;
    assert_eq!(st_gone, StatusCode::NOT_FOUND);

    std::fs::remove_dir_all(&site_dir).ok();
}

fn extract_cookie_pair(headers: &axum::http::HeaderMap, cookie_name: &str) -> Option<String> {
    let prefix = format!("{cookie_name}=");
    for val in headers.get_all(header::SET_COOKIE) {
        if let Ok(s) = val.to_str() {
            if let Some(first) = s.split(';').next() {
                if first.starts_with(&prefix) {
                    return Some(first.to_string());
                }
            }
        }
    }
    None
}

#[tokio::test]
async fn admin_console_and_app_user_cookies_are_isolated() {
    let store = Store::open_in_memory().unwrap();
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

    // 1. Bootstrap superuser with set_cookie: true -> sets hs_admin (NOT hs_session)
    let (st_boot, hdrs_boot, _) = send(
        &app,
        "POST",
        "/v1/superusers:bootstrap",
        None,
        &[("x-homestead-console", "1")],
        Some(json!({
            "email": "admin@example.com",
            "password": "admin-password-123",
            "display_name": "Admin",
            "set_cookie": true
        })),
    )
    .await;
    assert_eq!(st_boot, StatusCode::OK);
    let admin_cookie =
        extract_cookie_pair(&hdrs_boot, "hs_admin").expect("expected hs_admin Set-Cookie");
    assert!(
        extract_cookie_pair(&hdrs_boot, "hs_session").is_none(),
        "superuser bootstrap must not set end-user hs_session cookie"
    );

    // 2. Superuser hs_admin cookie does NOT authenticate app requests (without X-Homestead-Console: 1)
    let (st_app_unauth, _, _) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &admin_cookie)],
        None,
    )
    .await;
    assert_eq!(st_app_unauth, StatusCode::UNAUTHORIZED);

    // 3. Superuser hs_admin cookie DOES authenticate Console requests (with X-Homestead-Console: 1)
    let (st_console_ok, _, body_console) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &admin_cookie), ("x-homestead-console", "1")],
        None,
    )
    .await;
    assert_eq!(st_console_ok, StatusCode::OK);
    let me_console: Value = serde_json::from_slice(&body_console).unwrap();
    assert_eq!(me_console["is_superuser"], true);

    // 4. Enable open signup from Console using hs_admin cookie, then sign up an end-user
    let (st_cfg, _, _) = send(
        &app,
        "PATCH",
        "/v1/auth/settings",
        None,
        &[
            ("cookie", &admin_cookie),
            ("x-homestead-console", "1"),
            ("x-homestead-request", "1"),
        ],
        Some(json!({ "signup_mode": "open" })),
    )
    .await;
    assert_eq!(st_cfg, StatusCode::OK);

    let (st_up, hdrs_up, _) = send(
        &app,
        "POST",
        "/v1/auth:signUp",
        None,
        &[],
        Some(json!({
            "email": "alice@example.com",
            "password": "alice-password-123",
            "display_name": "Alice",
            "set_cookie": true
        })),
    )
    .await;
    assert_eq!(st_up, StatusCode::OK);
    let user_cookie =
        extract_cookie_pair(&hdrs_up, "hs_session").expect("expected hs_session Set-Cookie");
    assert!(extract_cookie_pair(&hdrs_up, "hs_admin").is_none());

    // 5. With BOTH cookies present in the browser:
    //    - `/` sees Alice (`users/...`, not superuser)
    //    - `/_/` (`X-Homestead-Console: 1`) sees Admin (`superusers/...`, is_superuser=true)
    let both_cookies = format!("{admin_cookie}; {user_cookie}");
    let (st_app_me, _, body_app_me) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &both_cookies)],
        None,
    )
    .await;
    assert_eq!(st_app_me, StatusCode::OK);
    let me_app: Value = serde_json::from_slice(&body_app_me).unwrap();
    assert_eq!(me_app["is_superuser"], false);
    assert!(me_app["principal"]
        .as_str()
        .unwrap()
        .starts_with("users/"));

    let (st_con_me, _, body_con_me) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &both_cookies), ("x-homestead-console", "1")],
        None,
    )
    .await;
    assert_eq!(st_con_me, StatusCode::OK);
    let me_con: Value = serde_json::from_slice(&body_con_me).unwrap();
    assert_eq!(me_con["is_superuser"], true);

    // 6. Signing out from the hosted app (`/`) clears hs_session ONLY; Console stays signed in!
    let (st_so_app, hdrs_so_app, _) = send(
        &app,
        "POST",
        "/v1/auth:signOut",
        None,
        &[("cookie", &both_cookies), ("x-homestead-request", "1")],
        Some(json!({})),
    )
    .await;
    assert_eq!(st_so_app, StatusCode::OK);
    assert!(extract_cookie_pair(&hdrs_so_app, "hs_session").is_some());
    assert!(extract_cookie_pair(&hdrs_so_app, "hs_admin").is_none());

    let (st_still_admin, _, _) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &admin_cookie), ("x-homestead-console", "1")],
        None,
    )
    .await;
    assert_eq!(st_still_admin, StatusCode::OK);

    // 7. Signing out from Console (`/_/`) clears hs_admin and revokes the admin token.
    let (st_so_con, hdrs_so_con, _) = send(
        &app,
        "POST",
        "/v1/auth:signOut",
        None,
        &[
            ("cookie", &admin_cookie),
            ("x-homestead-request", "1"),
            ("x-homestead-console", "1"),
        ],
        Some(json!({})),
    )
    .await;
    assert_eq!(st_so_con, StatusCode::OK);
    assert!(extract_cookie_pair(&hdrs_so_con, "hs_admin").is_some());

    let (st_revoked, _, _) = send(
        &app,
        "GET",
        "/v1/auth/me",
        None,
        &[("cookie", &admin_cookie), ("x-homestead-console", "1")],
        None,
    )
    .await;
    assert_eq!(st_revoked, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn anonymous_public_cel_policies_are_strictly_opt_in() {
    let (hub, admin_tok) = setup_admin_hub();
    let app = router(hub);

    // 1. Create a private collection (default: no anonymous access)
    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/types",
        Some(&admin_tok),
        &[],
        Some(json!({
            "name": "private_notes",
            "fields": [{ "name": "body", "kind": "string", "required": true }]
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Even a wildcard "*" grant must NEVER grant access to unauthenticated callers!
    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/grants",
        Some(&admin_tok),
        &[],
        Some(json!({
            "subject": "*",
            "resource": "private_notes",
            "verbs": ["read", "create"],
            "effect": "allow"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/private_notes?id=n1",
        Some(&admin_tok),
        &[],
        Some(json!({ "body": "top secret" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Create a public blog collection with row-level & field-level CEL rules
    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/types",
        Some(&admin_tok),
        &[],
        Some(json!({
            "name": "posts",
            "fields": [
                { "name": "title", "kind": "string", "required": true },
                { "name": "published", "kind": "bool", "default": false },
                { "name": "internal_notes", "kind": "string" }
            ],
            "policy": {
                "read": { "allow": "record.published == true || actor.is_authenticated" },
                "fields": {
                    "internal_notes": { "read": "actor.is_authenticated" }
                }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/posts?id=p1",
        Some(&admin_tok),
        &[],
        Some(json!({
            "title": "Hello Public World",
            "published": true,
            "internal_notes": "editor-only note"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/posts?id=p2",
        Some(&admin_tok),
        &[],
        Some(json!({
            "title": "Unpublished Draft",
            "published": false,
            "internal_notes": "draft secret"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Create a public waitlist collection (anonymous create only, private read/update/delete)
    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/types",
        Some(&admin_tok),
        &[],
        Some(json!({
            "name": "waitlist",
            "fields": [{ "name": "email", "kind": "string", "required": true }],
            "policy": {
                "create": { "allow": "true" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Create a moderated public intake form (anonymous create -> Proposal)
    let (st, _, _) = send(
        &app,
        "POST",
        "/v1/types",
        Some(&admin_tok),
        &[],
        Some(json!({
            "name": "submissions",
            "fields": [{ "name": "message", "kind": "string", "required": true }],
            "policy": {
                "create": { "allow": "true", "require_proposal": "true" }
            }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // --- Verify private collections & users stay 401 ---
    for path in [
        "/v1/private_notes",
        "/v1/private_notes/n1",
        "/v1/users",
        "/v1/posts/p1/revisions",
        "/v1/posts/p1/grants",
        "/v1/waitlist",
    ] {
        let (st, _, _) = send(&app, "GET", path, None, &[], None).await;
        assert_eq!(
            st,
            StatusCode::UNAUTHORIZED,
            "expected 401 on anonymous GET {path}"
        );
    }

    // Invalid bearer token must NOT silently degrade to anonymous even on a public collection!
    let (st_bad_tok, _, _) = send(&app, "GET", "/v1/posts", Some("hsx_invalid_token"), &[], None).await;
    assert_eq!(st_bad_tok, StatusCode::UNAUTHORIZED);

    // --- Verify public read with row filter + field redaction ---
    let (st_list, _, body_list) = send(&app, "GET", "/v1/posts", None, &[], None).await;
    assert_eq!(st_list, StatusCode::OK);
    let list_json: Value = serde_json::from_slice(&body_list).unwrap();
    let results = list_json["results"].as_array().unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["id"], "p1");
    assert_eq!(results[0]["title"], "Hello Public World");
    assert!(
        results[0].get("internal_notes").is_none(),
        "internal_notes must be redacted for anonymous readers"
    );

    let (st_get_pub, _, body_pub) = send(&app, "GET", "/v1/posts/p1", None, &[], None).await;
    assert_eq!(st_get_pub, StatusCode::OK);
    let pub_json: Value = serde_json::from_slice(&body_pub).unwrap();
    assert!(pub_json.get("internal_notes").is_none());

    let (st_get_draft, _, _) = send(&app, "GET", "/v1/posts/p2", None, &[], None).await;
    assert_eq!(st_get_draft, StatusCode::NOT_FOUND);

    // --- Verify anonymous write (waitlist) + blocked update/delete ---
    let (st_wl, _, body_wl) = send(
        &app,
        "POST",
        "/v1/waitlist?id=wl1",
        None,
        &[],
        Some(json!({ "email": "fan@example.com" })),
    )
    .await;
    assert_eq!(st_wl, StatusCode::OK);
    let wl_json: Value = serde_json::from_slice(&body_wl).unwrap();
    assert_eq!(wl_json["email"], "fan@example.com");
    assert_eq!(wl_json["owner"], "household");

    let (st_wl_patch, _, _) = send(
        &app,
        "PATCH",
        "/v1/waitlist/wl1",
        None,
        &[],
        Some(json!({ "email": "hacked@example.com" })),
    )
    .await;
    assert_eq!(st_wl_patch, StatusCode::UNAUTHORIZED);

    let (st_wl_del, _, _) = send(&app, "DELETE", "/v1/waitlist/wl1", None, &[], None).await;
    assert_eq!(st_wl_del, StatusCode::UNAUTHORIZED);

    // --- Verify anonymous submission -> Proposal (`202 Accepted`) ---
    let (st_sub, _, body_sub) = send(
        &app,
        "POST",
        "/v1/submissions",
        None,
        &[],
        Some(json!({ "message": "Please review my public submission" })),
    )
    .await;
    assert_eq!(st_sub, StatusCode::ACCEPTED);
    let sub_json: Value = serde_json::from_slice(&body_sub).unwrap();
    assert_eq!(sub_json["done"], false);

    // Operator sees the anonymous proposal in the inbox
    let (st_props, _, body_props) =
        send(&app, "GET", "/v1/proposals", Some(&admin_tok), &[], None).await;
    assert_eq!(st_props, StatusCode::OK);
    let props_json: Value = serde_json::from_slice(&body_props).unwrap();
    let props = props_json["results"].as_array().unwrap();
    assert!(props.iter().any(|p| p["proposed_by"] == "anonymous"));

    // --- Verify policy simulator supports actor="anonymous" ---
    let (st_exp, _, body_exp) = send(
        &app,
        "POST",
        "/v1/policies:explain",
        Some(&admin_tok),
        &[],
        Some(json!({
            "actor": "anonymous",
            "verb": "read",
            "resource": "posts/p1"
        })),
    )
    .await;
    assert_eq!(st_exp, StatusCode::OK);
    let exp_json: Value = serde_json::from_slice(&body_exp).unwrap();
    assert_eq!(exp_json["decision"], "allow");
    assert_eq!(exp_json["redacted_fields"], json!(["internal_notes"]));
}


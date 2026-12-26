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

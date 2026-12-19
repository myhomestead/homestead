//! End-to-end tests for Phase 1 front-door architectural hardening:
//! - Default-deny front-door policy (`apps_and_shares`, `shares_only`, `full_remote`)
//! - Timed local-only remote-admin unlock & automatic snap-back
//! - Session-bound WebAuthn step-up confirmation (`sessions:startStepUp` / `:finishStepUp`)
//! - App-origin gate cookie (`__Host-hs_app` via `/_homestead/enter`) and `sdk.d.ts` hiding
//! - `__Host-hs_session` enforcement over the front door (blocks sibling cookie tossing)
//! - `GET /oauth/authorize` auth gate before external metadata fetches over the front door
//! - Permanent front-door blocking of `/sandboxes/*` and preview hosts.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::Engine;
use homestead_core::Store;
use homestead_apps::frontdoor::FrontDoorClient;
use homestead_apps::{router_shared, Config, Hub};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;
use webauthn_authenticator_rs::WebauthnAuthenticator;
use webauthn_rs::prelude::Url;

const ORIGIN: &str = "https://ellis.front.test";

struct TestHub {
    hub: Arc<Hub>,
    router: axum::Router,
    admin_token: String,
    admin_token_b: String,
}

fn setup_hub() -> TestHub {
    let store = Store::open_in_memory().unwrap();
    let setup_tok = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let admin_token = store
        .start_session("people/alex", Some("phone-a"))
        .unwrap()
        .token;
    let admin_token_b = store
        .start_session("people/alex", Some("phone-b"))
        .unwrap()
        .token;
    store.revoke_token(&setup_tok.token).unwrap();

    // Install built-in grocery-list example so we have a real app & collection.
    let files: BTreeMap<String, Vec<u8>> = homestead_core::examples::EXAMPLES
        .iter()
        .filter(|(app, _, _)| *app == "grocery-list")
        .map(|(_, path, body)| ((*path).to_string(), body.as_bytes().to_vec()))
        .collect();
    store.install_app(&files, "people/alex").unwrap();

    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: ORIGIN.to_string(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let router = router_shared(hub.clone());
    TestHub {
        hub,
        router,
        admin_token,
        admin_token_b,
    }
}

async fn send(
    router: &axum::Router,
    method: Method,
    uri: &str,
    host: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
    via_front_door: bool,
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let body = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = builder.body(body).unwrap();
    if via_front_door {
        req.extensions_mut()
            .insert(FrontDoorClient("203.0.113.55".into()));
    }
    let res = router.clone().oneshot(req).await.unwrap();
    let st = res.status();
    let hdrs = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (st, hdrs, String::from_utf8_lossy(&bytes).into_owned())
}

fn auth_hdr(tok: &str) -> String {
    format!("Bearer {tok}")
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

#[tokio::test]
async fn default_apps_and_shares_policy_blocks_admin_control_plane_and_allows_family_apps() {
    let t = setup_hub();
    let auth = auth_hdr(&t.admin_token);

    // 1. Default policy is `apps_and_shares`.
    let (st, _, body) = send(
        &t.router,
        Method::GET,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let fd: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(fd["policy"], "apps_and_shares");

    // 2. Admin control plane and unlisted routes are BLOCKED (403) over the front door.
    for (method, path, payload) in [
        (Method::POST, "/v1/homestead:backup", Some(json!({}))),
        (
            Method::POST,
            "/v1/invites",
            Some(json!({ "person": "people/alex" })),
        ),
        (Method::GET, "/v1/auth-events", None),
        (
            Method::PATCH,
            "/v1/homestead/ai-settings",
            Some(json!({ "enabled": false })),
        ),
        (
            Method::POST,
            "/v1/people/alex:revokeAllAccess",
            Some(json!({})),
        ),
        (
            Method::PATCH,
            "/v1/homestead/front-door",
            Some(json!({ "policy": "full_remote" })),
        ),
        (
            Method::POST,
            "/v1/homestead/front-door:unlockRemoteAdmin",
            Some(json!({ "minutes": 15 })),
        ),
        (
            Method::POST,
            "/v1/future-unlisted-route",
            Some(json!({})),
        ),
    ] {
        let (st, _, body) = send(
            &t.router,
            method.clone(),
            path,
            "ellis.front.test",
            &[("authorization", &auth)],
            payload,
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 over front door for {method} {path}, got {st}: {body}"
        );
    }

    // 3. Family apps & registered dynamic collections WORK over the front door.
    let (st, _, _) = send(
        &t.router,
        Method::GET,
        "/v1/apps",
        "ellis.front.test",
        &[("authorization", &auth)],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &t.router,
        Method::POST,
        "/v1/grocery_items",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "item": "Oat milk" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Switch locally to `shares_only`: family collections and sign-in are now blocked.
    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "policy": "shares_only" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for (method, path) in [
        (Method::GET, "/v1/grocery_items"),
        (Method::GET, "/v1/apps"),
        (Method::POST, "/v1/sessions:startPasskeySignIn"),
        (Method::POST, "/mcp"),
    ] {
        let (st, _, _) = send(
            &t.router,
            method,
            path,
            "ellis.front.test",
            &[("authorization", &auth)],
            None,
            true,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 in shares_only for {path}");
    }

    // Guest invite claim route STILL passes policy in `shares_only` (returns 404/400 from handler, not policy 403).
    let (st, _, body) = send(
        &t.router,
        Method::POST,
        "/v1/invites/inv_nonexistent:claim",
        "ellis.front.test",
        &[],
        Some(json!({ "secret": "wrong" })),
        true,
    )
    .await;
    assert_ne!(st, StatusCode::FORBIDDEN, "invite claim should cross shares_only policy: {body}");
}

#[tokio::test]
async fn timed_remote_admin_unlock_requires_session_bound_passkey_step_up() {
    let t = setup_hub();
    let auth_a = auth_hdr(&t.admin_token);
    let auth_b = auth_hdr(&t.admin_token_b);

    // Register a real software passkey for Alex locally.
    let mut soft = WebauthnAuthenticator::new(SoftPasskey::new(true));
    let (st, _, start_reg_body) = send(
        &t.router,
        Method::POST,
        "/v1/people/alex:startPasskeyRegistration",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "display_name": "Alex Phone" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{start_reg_body}");
    let start_reg: Value = serde_json::from_str(&start_reg_body).unwrap();
    let ccr: webauthn_rs::prelude::CreationChallengeResponse =
        serde_json::from_value(start_reg["options"].clone()).unwrap();
    let reg_cred = soft
        .do_registration(
            Url::parse(ORIGIN).unwrap(),
            ccr,
        )
        .unwrap();
    let (st, _, fin_reg_body) = send(
        &t.router,
        Method::POST,
        "/v1/people/alex:finishPasskeyRegistration",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({
            "ceremony_id": start_reg["ceremony_id"],
            "credential": reg_cred,
        })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fin_reg_body}");

    // Unlock remote admin locally for 15 minutes.
    let (st, _, unlock_body) = send(
        &t.router,
        Method::POST,
        "/v1/homestead/front-door:unlockRemoteAdmin",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "minutes": 15 })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{unlock_body}");
    let unlock: Value = serde_json::from_str(&unlock_body).unwrap();
    assert!(unlock["remote_admin_until"].as_str().is_some());

    // Calling high-impact POST /v1/invites remotely WITHOUT step-up returns 403 step_up_required!
    let (st, _, err_body) = send(
        &t.router,
        Method::POST,
        "/v1/invites",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "person": "people/alex" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(
        err_body.contains("step_up_required"),
        "expected step_up_required, got: {err_body}"
    );

    // Complete real WebAuthn step-up on session A over the front door!
    let (st, _, su_start_body) = send(
        &t.router,
        Method::POST,
        "/v1/sessions:startStepUp",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{su_start_body}");
    let su_start: Value = serde_json::from_str(&su_start_body).unwrap();
    let rcr: webauthn_rs::prelude::RequestChallengeResponse =
        serde_json::from_value(su_start["options"].clone()).unwrap();
    let auth_cred = soft
        .do_authentication(Url::parse(ORIGIN).unwrap(), rcr)
        .unwrap();

    // Session B CANNOT hijack session A's step-up ceremony!
    let (st, _, _) = send(
        &t.router,
        Method::POST,
        "/v1/sessions:finishStepUp",
        "ellis.front.test",
        &[("authorization", &auth_b)],
        Some(json!({
            "ceremony_id": su_start["ceremony_id"],
            "credential": auth_cred,
        })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Re-run startStepUp + finishStepUp cleanly on session A.
    let (_, _, su_start2_body) = send(
        &t.router,
        Method::POST,
        "/v1/sessions:startStepUp",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({})),
        true,
    )
    .await;
    let su_start2: Value = serde_json::from_str(&su_start2_body).unwrap();
    let rcr2: webauthn_rs::prelude::RequestChallengeResponse =
        serde_json::from_value(su_start2["options"].clone()).unwrap();
    let auth_cred2 = soft
        .do_authentication(Url::parse(ORIGIN).unwrap(), rcr2)
        .unwrap();
    let (st, _, su_fin_body) = send(
        &t.router,
        Method::POST,
        "/v1/sessions:finishStepUp",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({
            "ceremony_id": su_start2["ceremony_id"],
            "credential": auth_cred2,
        })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{su_fin_body}");

    // Now session A succeeds on POST /v1/invites remotely!
    let (st, _, inv_body) = send(
        &t.router,
        Method::POST,
        "/v1/invites",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "person": "people/alex" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv_body}");

    // Session B (same admin, different token!) STILL gets 403 step_up_required!
    let (st, _, err_b) = send(
        &t.router,
        Method::POST,
        "/v1/invites",
        "ellis.front.test",
        &[("authorization", &auth_b)],
        Some(json!({ "person": "people/alex" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert!(err_b.contains("step_up_required"));

    // Locking remote admin locally immediately re-blocks POST /v1/invites even with step-up!
    let (st, _, _) = send(
        &t.router,
        Method::POST,
        "/v1/homestead/front-door:unlockRemoteAdmin",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "minutes": 0 })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = send(
        &t.router,
        Method::POST,
        "/v1/invites",
        "ellis.front.test",
        &[("authorization", &auth_a)],
        Some(json!({ "person": "people/alex" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn app_origin_gate_cookie_blocks_unauthenticated_scraping_and_sdk_dts() {
    let t = setup_hub();
    let app_host = "grocery-list.apps.ellis.front.test";

    // 1. `/_homestead/sdk.d.ts` is 404 over the front door (never leaks family schemas).
    let (st, _, _) = send(
        &t.router,
        Method::GET,
        "/_homestead/sdk.d.ts",
        app_host,
        &[],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Anonymous non-HTML client hitting app HTML or JS gets 401 (zero app code leaked).
    let (st, _, body) = send(&t.router, Method::GET, "/", app_host, &[], None, true).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(!body.contains("<!doctype"), "must not leak app HTML");

    let (st, _, _) = send(&t.router, Method::GET, "/app.js", app_host, &[], None, true).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 3. Anonymous browser (Accept: text/html) gets 302 redirect to :authorizePage.
    let (st, hdrs, _) = send(
        &t.router,
        Method::GET,
        "/",
        app_host,
        &[("accept", "text/html")],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FOUND);
    let loc = hdrs.get(header::LOCATION).unwrap().to_str().unwrap();
    assert_eq!(
        loc,
        "https://ellis.front.test/v1/apps/grocery-list:authorizePage?return_to=%2F"
    );

    // 4. Signed-in member hitting :authorizePage over front door gets /_homestead/enter?ticket=...#homestead_token=...
    let host_cookie = format!("__Host-hs_session={}", t.admin_token);
    let (st, hdrs, _) = send(
        &t.router,
        Method::GET,
        "/v1/apps/grocery-list:authorizePage?return_to=%2F",
        "ellis.front.test",
        &[("cookie", &host_cookie)],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FOUND);
    let enter_loc = hdrs.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    assert!(
        enter_loc.starts_with("https://grocery-list.apps.ellis.front.test/_homestead/enter?ticket=")
            && enter_loc.contains("#homestead_token="),
        "unexpected enter location: {enter_loc}"
    );
    let enter_path = enter_loc
        .strip_prefix("https://grocery-list.apps.ellis.front.test")
        .unwrap()
        .split('#')
        .next()
        .unwrap();

    // 5. Visiting /_homestead/enter exchanges the single-use ticket for __Host-hs_app cookie.
    let (st, hdrs, _) = send(
        &t.router,
        Method::GET,
        enter_path,
        app_host,
        &[],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FOUND);
    assert_eq!(hdrs.get(header::LOCATION).unwrap().to_str().unwrap(), "/");
    let set_cookie = hdrs.get(header::SET_COOKIE).unwrap().to_str().unwrap().to_string();
    assert!(
        set_cookie.starts_with("__Host-hs_app=")
            && set_cookie.contains("HttpOnly")
            && set_cookie.contains("Secure")
            && set_cookie.contains("Path=/"),
        "bad app gate cookie: {set_cookie}"
    );
    let gate_pair = set_cookie.split(';').next().unwrap();

    // Replaying the same single-use ticket fails!
    let (st, _, _) = send(
        &t.router,
        Method::GET,
        enter_path,
        app_host,
        &[],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 6. With the __Host-hs_app gate cookie, the app page loads cleanly (200 OK).
    let (st, _, body) = send(
        &t.router,
        Method::GET,
        "/",
        app_host,
        &[("cookie", gate_pair)],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.to_ascii_lowercase().contains("<html") || body.to_ascii_lowercase().contains("<!doctype"));
}

#[tokio::test]
async fn host_cookie_prefix_prevents_sibling_subdomain_cookie_tossing_and_gates_oauth_and_sandboxes() {
    let t = setup_hub();

    // 1. HTTPS session_cookie emits __Host-hs_session with Secure & Path=/.
    let sc = t.hub.session_cookie(Some("tok123"), 3600);
    assert!(
        sc.starts_with("__Host-hs_session=tok123; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600; Secure"),
        "unexpected cookie: {sc}"
    );

    // 2. Bare `hs_session` cookie (tossed from a sibling subdomain on a shared relay) is REJECTED over the front door!
    let tossed = format!("hs_session={}", t.admin_token);
    let (st, _, _) = send(
        &t.router,
        Method::GET,
        "/v1/sessions/current",
        "ellis.front.test",
        &[("cookie", &tossed), ("x-homestead-request", "1")],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // `__Host-hs_session` is ACCEPTED over the front door!
    let valid_host = format!("__Host-hs_session={}", t.admin_token);
    let (st, _, _) = send(
        &t.router,
        Method::GET,
        "/v1/sessions/current",
        "ellis.front.test",
        &[("cookie", &valid_host), ("x-homestead-request", "1")],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Unauthenticated GET /oauth/authorize?client_id=https://... over the front door
    //    bounces to /#/signin WITHOUT issuing any outbound fetch or writing to SQLite!
    let challenge = b64url(&[1u8; 32]);
    let (st, hdrs, _) = send(
        &t.router,
        Method::GET,
        &format!(
            "/oauth/authorize?client_id=https://192.0.2.1/app.json&redirect_uri=https://192.0.2.1/cb&response_type=code&code_challenge={challenge}&code_challenge_method=S256"
        ),
        "ellis.front.test",
        &[],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FOUND);
    let loc = hdrs.get(header::LOCATION).unwrap().to_str().unwrap();
    assert!(
        loc.starts_with("/#/signin?next=%2Foauth%2Fauthorize"),
        "expected sign-in redirect before outbound fetch, got: {loc}"
    );

    // 4. Sandboxes and preview hosts are permanently blocked over the front door, even in `full_remote`.
    let auth = auth_hdr(&t.admin_token);
    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "policy": "full_remote" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Create a sandbox locally first.
    let (st, _, sb_body) = send(
        &t.router,
        Method::POST,
        "/v1/sandboxes",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "copy_apps": true, "sample_data": true })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{sb_body}");
    let sb: Value = serde_json::from_str(&sb_body).unwrap();
    let sb_id = sb["id"].as_str().unwrap();

    for (host, path) in [
        ("ellis.front.test", "/v1/sandboxes".to_string()),
        ("ellis.front.test", format!("/sandboxes/{sb_id}/v1/people")),
        (
            &format!("grocery-list--{sb_id}.apps.ellis.front.test"),
            "/".to_string(),
        ),
    ] {
        let (st, _, _) = send(
            &t.router,
            Method::GET,
            &path,
            host,
            &[("authorization", &auth)],
            None,
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected sandbox route {host}{path} to be blocked over front door"
        );
    }
}

#[tokio::test]
async fn front_door_blocks_restore_from_folder_and_allows_blob_head() {
    let t = setup_hub();
    let auth = auth_hdr(&t.admin_token);

    // Switch to full_remote and grant step-up for admin_token.
    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "policy": "full_remote" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    t.hub.front_door_policy.grant_step_up(&t.admin_token);

    // POST /v1/homestead:restoreFromFolder is PERMANENTLY local-only, even in full_remote with step-up!
    let (st, _, resp) = send(
        &t.router,
        Method::POST,
        "/v1/homestead:restoreFromFolder",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"folder": "/tmp"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");

    // HEAD /v1/blobs/{id}:download is allowed over the front door (for remote media players).
    let blob = t
        .hub
        .store
        .put_blob(b"0123456789", "video/mp4", "household", "people/alex")
        .unwrap();
    let (st, _, _) = send(
        &t.router,
        Method::HEAD,
        &format!("/v1/{}:download", blob.path),
        "ellis.front.test",
        &[("authorization", &auth)],
        None,
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn http2_authority_is_normalized_and_conflicts_or_rebinding_are_rejected() {
    let t = setup_hub();

    // 1. HTTP/2 request with `:authority` in URI and NO `Host` header must still
    //    classify the app origin and enforce `__Host-hs_app` gating (never falling
    //    through to Hub Console HTML).
    let mut h2_req = Request::builder()
        .method(Method::GET)
        .uri("https://grocery-list.apps.ellis.front.test/")
        .header(header::ACCEPT, "text/html")
        .body(Body::empty())
        .unwrap();
    h2_req
        .extensions_mut()
        .insert(FrontDoorClient("203.0.113.88".into()));
    let h2_res = t.router.clone().oneshot(h2_req).await.unwrap();
    assert_eq!(
        h2_res.status(),
        StatusCode::FOUND,
        "HTTP/2 app origin must redirect through :authorizePage, not serve Console"
    );
    let loc = h2_res
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        loc.contains("/v1/apps/grocery-list:authorizePage"),
        "unexpected redirect location: {loc}"
    );

    // 2. Conflicting `Host` and `:authority` must be rejected with 400.
    let conflict_req = Request::builder()
        .method(Method::GET)
        .uri("https://ellis.front.test/v1/homestead")
        .header(header::HOST, "grocery-list.apps.ellis.front.test")
        .body(Body::empty())
        .unwrap();
    let conflict_res = t.router.clone().oneshot(conflict_req).await.unwrap();
    assert_eq!(conflict_res.status(), StatusCode::BAD_REQUEST);

    // 3. DNS rebinding on local/LAN listener: unrecognized Host is rejected with 421.
    let rebind_req = Request::builder()
        .method(Method::GET)
        .uri("/v1/homestead")
        .header(header::HOST, "evil.attacker.example:8787")
        .body(Body::empty())
        .unwrap();
    let rebind_res = t.router.clone().oneshot(rebind_req).await.unwrap();
    assert_eq!(rebind_res.status(), StatusCode::MISDIRECTED_REQUEST);

    // Legitimate local and mDNS hosts still succeed.
    for ok_host in [
        "localhost:8787",
        "127.0.0.1:8787",
        "ellis-homestead.local:8787",
        "ellis.front.test",
    ] {
        let ok_req = Request::builder()
            .method(Method::GET)
            .uri("/v1/homestead")
            .header(header::HOST, ok_host)
            .body(Body::empty())
            .unwrap();
        let ok_res = t.router.clone().oneshot(ok_req).await.unwrap();
        assert_eq!(ok_res.status(), StatusCode::OK, "expected OK for {ok_host}");
    }
}

#[tokio::test]
async fn encoded_path_delimiters_and_front_door_policy_gaps_are_closed() {
    let t = setup_hub();
    let auth = auth_hdr(&t.admin_token);

    // Switch locally to full_remote (without step-up yet).
    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "policy": "full_remote" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Percent-encoded `:` (`%3A`) cannot bypass step-up or local-only rules.
    for encoded_path in [
        "/v1/apps/grocery-list%3AissueToken",
        "/v1/oauth-requests/req1%3Aapprove",
        "/v1/people/alex%3ArevokeAllAccess",
        "/v1/sessions%3AlocalSignIn",
    ] {
        let (st, _, body) = send(
            &t.router,
            Method::POST,
            encoded_path,
            "ellis.front.test",
            &[("authorization", &auth)],
            Some(json!({})),
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "expected 400 for encoded path {encoded_path}, got {st}: {body}"
        );
    }

    // 2. Permanently local-only routes blocked even in full_remote WITH step-up.
    t.hub.front_door_policy.grant_step_up(&t.admin_token);
    for (method, path, payload) in [
        (
            Method::POST,
            "/v1/homestead/front-door:listZones",
            Some(json!({"api_token": "tok"})),
        ),
        (Method::POST, "/v1/homestead/tailscale:enable", Some(json!({}))),
        (Method::POST, "/v1/homestead/tailscale:disable", Some(json!({}))),
        (Method::POST, "/v1/apps/demo:installLocal", Some(json!({}))),
        (
            Method::PATCH,
            "/v1/homestead",
            Some(json!({"remote_access": "local"})),
        ),
        (
            Method::PATCH,
            "/v1/homestead",
            Some(json!({
                "front_door": {
                    "kind": "cloudflare",
                    "name": "evil",
                    "domain": "attacker.example"
                }
            })),
        ),
    ] {
        let (st, _, body) = send(
            &t.router,
            method.clone(),
            path,
            "ellis.front.test",
            &[("authorization", &auth)],
            payload,
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {path}, got {st}: {body}"
        );
    }

    // 3. Step-up required for registry install, registry settings, app uninstall, and PATCH /v1/homestead.
    let auth_b = auth_hdr(&t.admin_token_b);
    for (method, path, payload) in [
        (
            Method::PATCH,
            "/v1/homestead",
            Some(json!({"display_name": "Renamed"})),
        ),
        (
            Method::PATCH,
            "/v1/homestead/registry-settings",
            Some(json!({"registries": []})),
        ),
        (
            Method::POST,
            "/v1/registry/recipes:install",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/v1/apps/grocery-list:uninstall",
            Some(json!({"data": "keep"})),
        ),
    ] {
        let (st, _, body) = send(
            &t.router,
            method.clone(),
            path,
            "ellis.front.test",
            &[("authorization", &auth_b)],
            payload,
            true,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{method} {path}: {body}");
        assert!(
            body.contains("step_up_required"),
            "expected step_up_required for {method} {path}, got: {body}"
        );
    }

    // 4. Front-door domain validation rejects URL/query-string injection characters.
    for bad_domain in [
        "example.com&account=evil",
        "example.com?foo=bar",
        "example.com#frag",
        "example.com/path",
        "user@example.com",
    ] {
        let s = homestead_apps::frontdoor::Settings {
            kind: "cloudflare".into(),
            relay: String::new(),
            name: "ellis".into(),
            domain: bad_domain.into(),
            certificates: "cloudflare".into(),
            fingerprint: String::new(),
            invite_code: String::new(),
            connect_uri: String::new(),
        };
        assert!(
            s.validate().is_err(),
            "expected domain {bad_domain:?} to be rejected"
        );
    }
}

#[tokio::test]
async fn tailscale_proxy_never_gets_loopback_or_pairing_or_legacy_cookie() {
    use homestead_apps::tailscale::TailscaleClient;

    let store = Store::open_in_memory().unwrap();
    let setup_tok = store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let admin_token = store
        .start_session("people/alex", Some("mac"))
        .unwrap()
        .token;
    store.revoke_token(&setup_tok.token).unwrap();
    store
        .put_setting("tailscale_origin", "https://ellis.tail1234.ts.net")
        .unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "https://ellis.tail1234.ts.net".into(),
                setup_code: None,
                sandbox: None,
                local_key: Some("super-secret-local-key-1234567890abcdef".into()),
            },
        )
        .unwrap(),
    );
    let router = router_shared(hub);

    // Even if ConnectInfo is 127.0.0.1, TailscaleClient prevents loopback classification.
    let mut local_signin = Request::builder()
        .method(Method::POST)
        .uri("/v1/sessions:localSignIn")
        .header(header::HOST, "ellis.tail1234.ts.net")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"key": "super-secret-local-key-1234567890abcdef"}).to_string(),
        ))
        .unwrap();
    local_signin
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(
            "127.0.0.1:54321".parse::<std::net::SocketAddr>().unwrap(),
        ));
    local_signin
        .extensions_mut()
        .insert(TailscaleClient("ts:bob@example.com".into()));
    let res = router.clone().oneshot(local_signin).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert!(
        res.headers().contains_key(header::STRICT_TRANSPORT_SECURITY),
        "Tailscale responses must emit HSTS"
    );

    // Device pairing is blocked over Tailscale.
    let mut pair_req = Request::builder()
        .method(Method::POST)
        .uri("/v1/device-pairings")
        .header(header::HOST, "ellis.tail1234.ts.net")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    pair_req
        .extensions_mut()
        .insert(TailscaleClient("ts:bob@example.com".into()));
    let pair_res = router.clone().oneshot(pair_req).await.unwrap();
    assert_eq!(pair_res.status(), StatusCode::FORBIDDEN);

    // Plain `hs_session` cookie is rejected over Tailscale; `__Host-hs_session` is accepted.
    let mut legacy_cookie = Request::builder()
        .method(Method::GET)
        .uri("/v1/sessions/current")
        .header(header::HOST, "ellis.tail1234.ts.net")
        .header("x-homestead-request", "1")
        .header(header::COOKIE, format!("hs_session={admin_token}"))
        .body(Body::empty())
        .unwrap();
    legacy_cookie
        .extensions_mut()
        .insert(TailscaleClient("ts:bob@example.com".into()));
    let legacy_res = router.clone().oneshot(legacy_cookie).await.unwrap();
    assert_eq!(legacy_res.status(), StatusCode::UNAUTHORIZED);

    let mut host_cookie = Request::builder()
        .method(Method::GET)
        .uri("/v1/sessions/current")
        .header(header::HOST, "ellis.tail1234.ts.net")
        .header("x-homestead-request", "1")
        .header(header::COOKIE, format!("__Host-hs_session={admin_token}"))
        .body(Body::empty())
        .unwrap();
    host_cookie
        .extensions_mut()
        .insert(TailscaleClient("ts:bob@example.com".into()));
    let host_res = router.clone().oneshot(host_cookie).await.unwrap();
    assert_eq!(host_res.status(), StatusCode::OK);
}

#[tokio::test]
async fn guest_shares_cannot_inspect_blobs_or_use_mcp_and_scopes_are_enforced() {
    let t = setup_hub();
    let auth = auth_hdr(&t.admin_token);

    // Create a guest person, upload a blob, and install documents (which has a `packet` surface).
    let docs_files: BTreeMap<String, Vec<u8>> = homestead_core::examples::EXAMPLES
        .iter()
        .filter(|(app, _, _)| *app == "documents")
        .map(|(_, path, body)| ((*path).to_string(), body.as_bytes().to_vec()))
        .collect();
    t.hub.store.install_app(&docs_files, "people/alex").unwrap();
    t.hub
        .store
        .create(
            "people",
            Some("cpa"),
            json!({"display_name": "CPA", "role": "guest"}),
            "people/alex",
        )
        .unwrap();
    let blob = t
        .hub
        .store
        .put_blob(b"Tax statement 2025", "text/plain", "household", "people/alex")
        .unwrap();
    let share = t
        .hub
        .store
        .publish_share(homestead_core::share::Publish {
            app_id: "documents",
            surface: "packet",
            id: None,
            people: vec!["people/cpa".into()],
            data: json!({"title": "Packet"}),
            files: vec![blob.path.clone()],
            expire_time: None,
        })
        .unwrap();
    let share_tok = t
        .hub
        .store
        .issue_share_token(&share.id, "people/cpa")
        .unwrap()
        .token;

    // Guest share token CAN download the allowlisted blob, CANNOT inspect it.
    let (st_dl, _, _) = send(
        &t.router,
        Method::GET,
        &format!("/v1/{}:download", blob.path),
        "ellis.front.test",
        &[("authorization", &auth_hdr(&share_tok))],
        None,
        true,
    )
    .await;
    assert_eq!(st_dl, StatusCode::OK);

    let (st_ins, _, body_ins) = send(
        &t.router,
        Method::GET,
        &format!("/v1/{}:inspect", blob.path),
        "ellis.front.test",
        &[("authorization", &auth_hdr(&share_tok))],
        None,
        true,
    )
    .await;
    assert_eq!(st_ins, StatusCode::FORBIDDEN, "{body_ins}");

    // Even in shares_only mode, /v1/blobs/{id}:inspect is blocked by frontdoor_policy.
    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"policy": "shares_only"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st_so, _, _) = send(
        &t.router,
        Method::GET,
        &format!("/v1/{}:inspect", blob.path),
        "ellis.front.test",
        &[("authorization", &auth)],
        None,
        true,
    )
    .await;
    assert_eq!(st_so, StatusCode::FORBIDDEN);

    // Guest share token cannot call POST /mcp.
    let (st_mcp_guest, _, _) = send(
        &t.router,
        Method::POST,
        "/mcp",
        "ellis.front.test",
        &[("authorization", &auth_hdr(&share_tok))],
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})),
        false,
    )
    .await;
    assert_eq!(st_mcp_guest, StatusCode::FORBIDDEN);

    // An app without `schema:read` cannot call MCP `validate_app`, and without `ai:use`
    // cannot invoke `AiService::embed_text`.
    t.hub
        .store
        .create_app(Some("narrow-app"), "Narrow", vec!["grocery_items:read".into()])
        .unwrap();
    let narrow_tok = t.hub.store.issue_app_token("narrow-app").unwrap().token;
    let (st_val, _, body_val) = send(
        &t.router,
        Method::POST,
        "/mcp",
        "ellis.front.test",
        &[("authorization", &auth_hdr(&narrow_tok))],
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "validate_app",
                "arguments": {
                    "files": {
                        "manifest.json": "{\"manifest_version\":1,\"id\":\"grocery-list\",\"display_name\":\"X\",\"version\":\"9.9.9\",\"permissions\":[\"grocery_items:read\"]}"
                    }
                }
            }
        })),
        false,
    )
    .await;
    assert_eq!(st_val, StatusCode::OK, "{body_val}");
    let mcp_json: Value = serde_json::from_str(&body_val).unwrap();
    assert_eq!(
        mcp_json["result"]["isError"], true,
        "validate_app must require schema:read: {body_val}"
    );

    let narrow_principal = t.hub.store.authenticate(&narrow_tok).unwrap();
    let embed_err = homestead_apps::ai::AiService::embed_text(&t.hub, &narrow_principal, "milk")
        .expect_err("app without ai:use must not invoke embeddings");
    assert_eq!(embed_err.code(), "permission_denied");

    // Cloud AI base_url rejects cleartext remote http:// and metadata IP 169.254.169.254.
    assert!(!homestead_core::ai::is_valid_cloud_base_url(
        "http://api.openai.com/v1"
    ));
    assert!(!homestead_core::ai::is_valid_cloud_base_url(
        "https://169.254.169.254/latest/meta-data"
    ));
    assert!(homestead_core::ai::is_valid_cloud_base_url(
        "https://api.openai.com/v1"
    ));
    assert!(homestead_core::ai::is_valid_cloud_base_url(
        "http://127.0.0.1:8080"
    ));
}

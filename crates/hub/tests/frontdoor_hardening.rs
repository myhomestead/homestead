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
use homestead_hub::frontdoor::FrontDoorClient;
use homestead_hub::{router_shared, Config, Hub};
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
async fn front_door_blocks_grant_group_and_invite_guest_mutations_but_allows_remote_claim_and_reads() {
    let t = setup_hub();
    let auth = auth_hdr(&t.admin_token);

    // Locally create a group, a guest, an album-like grant, and an app invite.
    let (st, _, gp_body) = send(
        &t.router,
        Method::POST,
        "/v1/groups?id=gp-family",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"display_name": "Family"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gp_body}");

    let (st, _, inv_body) = send(
        &t.router,
        Method::POST,
        "/v1/apps/grocery-list:inviteGuest",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"id": "grandma", "display_name": "Grandma", "groups": ["groups/gp-family"]})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inv_body}");
    let inv: Value = serde_json::from_str(&inv_body).unwrap();
    let inv_id = inv["invite"]["id"].as_str().unwrap();
    let inv_secret = inv["secret"].as_str().unwrap();
    let grant_id = inv["grants"][0]["id"].as_str().unwrap();

    // 1. Over the front door under default `apps_and_shares`, ALL access-control mutations MUST be 403!
    for (method, path, body) in [
        (
            Method::POST,
            "/v1/grants".to_string(),
            Some(json!({"grantee": "people/grandma", "target": "apps/grocery-list", "role": "app_access"})),
        ),
        (
            Method::PATCH,
            format!("/v1/grants/{grant_id}"),
            Some(json!({"role": "app_access"})),
        ),
        (Method::DELETE, format!("/v1/grants/{grant_id}"), None),
        (
            Method::POST,
            "/v1/groups".to_string(),
            Some(json!({"display_name": "New Group"})),
        ),
        (
            Method::PATCH,
            "/v1/groups/gp-family".to_string(),
            Some(json!({"display_name": "Renamed"})),
        ),
        (
            Method::POST,
            "/v1/groups/gp-family:addMember".to_string(),
            Some(json!({"person": "people/alex"})),
        ),
        (Method::DELETE, "/v1/groups/gp-family".to_string(), None),
        (
            Method::POST,
            "/v1/apps/grocery-list:inviteGuest".to_string(),
            Some(json!({"display_name": "Remote Guest"})),
        ),
        (
            Method::PATCH,
            "/v1/types/grocery_items".to_string(),
            Some(json!({"member_default": "none"})),
        ),
    ] {
        let (st, _, resp) = send(
            &t.router,
            method.clone(),
            &path,
            "ellis.front.test",
            &[("authorization", &auth)],
            body,
            true,
        )
        .await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected {method} {path} to be blocked over front door in apps_and_shares, got {st}: {resp}"
        );
    }

    // 2. Remote app invite claim (`:claimForApp`) and read-only permission/grant/group endpoints WORK!
    let (st, _, claim_body) = send(
        &t.router,
        Method::POST,
        &format!("/v1/invites/{inv_id}:claimForApp"),
        "ellis.front.test",
        &[],
        Some(json!({"secret": inv_secret, "device_name": "Grandma iPhone"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{claim_body}");
    let claimed: Value = serde_json::from_str(&claim_body).unwrap();
    let gm_auth = auth_hdr(claimed["access_token"].as_str().unwrap());

    for (hdr, path) in [
        (&gm_auth, "/v1/permissions"),
        (&gm_auth, "/v1/grants"),
        (&auth, "/v1/groups"),
        (&auth, "/v1/groups/gp-family"),
    ] {
        let (st, _, resp) = send(
            &t.router,
            Method::GET,
            path,
            "ellis.front.test",
            &[("authorization", hdr)],
            None,
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "expected GET {path} to work over front door: {resp}");
    }

    // 3. In `full_remote` mode, grant/group/inviteGuest mutations require passkey step-up!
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

    let (st, _, resp) = send(
        &t.router,
        Method::POST,
        "/v1/groups",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"display_name": "Needs StepUp"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");
    assert!(resp.contains("step_up_required"), "{resp}");

    let (st, _, resp) = send(
        &t.router,
        Method::POST,
        "/v1/apps/grocery-list:inviteGuest",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"display_name": "Needs StepUp"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");
    assert!(resp.contains("step_up_required"), "{resp}");

    // Grant step-up for admin_token -> now succeeds over front door in full_remote!
    t.hub.front_door_policy.grant_step_up(&t.admin_token);
    let (st, _, resp) = send(
        &t.router,
        Method::POST,
        "/v1/groups",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({"display_name": "Allowed After StepUp"})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{resp}");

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

    // Universal Links / App Links well-known endpoints and per-app `/apps/{id}/i/{invite}`
    // are allowed over the front door even in `shares_only` mode, while `PATCH /v1/apps/{id}/native-links`
    // is blocked in `apps_and_shares`.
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
    for path in [
        "/.well-known/apple-app-site-association",
        "/.well-known/assetlinks.json",
        "/apps/family-photos/i/inv-test-123",
    ] {
        let (st, _, body) = send(
            &t.router,
            Method::GET,
            path,
            "ellis.front.test",
            &[],
            None,
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "expected 200 for {path}: {body}");
    }

    let (st, _, _) = send(
        &t.router,
        Method::PATCH,
        "/v1/homestead/front-door",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "policy": "apps_and_shares" })),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, resp) = send(
        &t.router,
        Method::PATCH,
        "/v1/apps/photos/native-links",
        "ellis.front.test",
        &[("authorization", &auth)],
        Some(json!({ "url_scheme": "app.photos" })),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");
}

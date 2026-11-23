//! End-to-end tests for OpenAI "Sign in with ChatGPT" (open-source OAuth 2.0 +
//! PKCE + dynamic client registration + RS256 JWKS verification + Responses API
//! streaming + serialized refresh + revocation) and per-provider API key storage
//! across OpenAI, Claude (Anthropic), and Gemini (Google).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use base64::Engine;
use homestead_core::Store;
use homestead_hub::{Config, Hub};
use http_body_util::BodyExt;
use ring::rand::SystemRandom;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tower::ServiceExt;

/// Throwaway test-only RSA-2048 PKCS#8 DER keypair for mock OIDC RS256 ID-token signing.
const TEST_RSA_PKCS8_B64: &str = "MIIEpAIBAAKCAQEA3gLcmjiy95xrcxtqLpkWmnt6b1nL3G97ijs8t0lsCOaMWpbofK1HhBX57sWpvCdDpa1uhG7zyAv0z/d7z4Ox+6oWFwWE8SBh3U6xqlOZ0pNClBKpp0Ja83O4EvR6dEfhn6R4aEKPCEHfjGlyMFiKfpPn8GTJPzJxXxDqv6xhOhbYU8Z5AiQXfTCn8HyKWjW92URqlvURaynwZkgVO+4wQMbuMexYdEtX8KfOmx17c4z9lRMkLviQ9AH+4s6QoRxdq0a7rsKl+bvpn085lqFcCr1Aq2vbsSLRyjkTNyMbRsI0PAzqCLZy53Vj04nKSXMR5pyqZuLVUQNXLw8hE2tp0QIDAQABAoIBABQjLVBd0Tnteb+UnoKAh1DW32mnOvsRL6L/sYeshLyf8N4srwTUENcVyThTvIwhAZ1PCGXBzKH6F6gfeh7+ApBhwqQu73qRpd7Viv74m0zC57iXosTVm3tWpT0u6MaQWJJK8FMAqomks/q/+8gP1+wYTWL8OVbeo/LsDWb6Y01J5vAGcwPU5gn13PxRv9kfsb7XjACexNkMCvRDPl7lqbV5MtUABhSZ4kgnmE256mUdYtyBf8BN52Nrux4YqBs5HfYo0hG9FG6OTG+DQzoSty8GGBgKW6JgnLvm/XWN5HcSbwX5rmKiXmOAeo27zaGsJXii0CHgcXaC0AQzWFowjhMCgYEA8RAqQEt7b7rwVjpG57auEEZJMixDwTJe4nZv55vtdaB3oihcAKc3Vw6YpB9Fm4EHKWbERHbXnlGtYFrxxuixHzbBQiz0DiHd/zKWedttZCWoIBmDLwIGGzvClpSb8ELAT9WX4jZhS3exBfT4IOt0jqqWuNkbfgP0QiDRSsqHB+cCgYEA68R8t75DdUVo9A8bbEvThWoZnATajKvpIqNUt21QWgaHT7t+QI/n42zG55cHhWFcKhmqGJhXDPnVYcuBez1UWNIRZ5Fj3uUI6qBpplR5UEEDrkqH21s7f/MNliCg9pBh1kHdVwwzeeljbMhEeS2vT1Q2qPspGwMPtJxntysz6YcCgYEAhLZRjHQB0NEp307WGlsIGQ2Y3nZgFsyUUDjEAs5lPIzLUArIG9PzM4plnnVY7PNr7e8Vvltu+UoeGR34XXldicGrQ7Nb6Svb+9Lt5MhYwPm6RXHGNur2UafkyOGnt+4H0evVYkRt7A5I9u6WbAk0chaYQ8vCxu2GW6GVl4dIL6ECgYAkIDVkCjlX7MzKKM5w56V/meRWrb+3MlhEwHYorQ1U3g85vmb4CZTkmjRYJCI449Q1dz1DC4S7LkTt+Trb4WfdPEMCdZqx+rJFEVNe8y6rh2rC+BSdHfud/WYljNZdMX5sUCdUQUBZ+9MKRh2H2+Iy65p8hg+kXfG4IQcbX/lSXQKBgQC0y0HXKmfsnXV/8Zy1Uj7nxMjZeWBNHehTh/UGErdPyNidMO/FTrIVcRPMdvxdDS26uDRcZhNsciaPmiorhr0mjGg4R+JKDhBEEN7Xg8/sJHDUiCBboDoT1cSaxBRd9ssJytKpkfk5aWs8+bV2BuIY1/jhpiBEfBz/CEkjOeTMug==";
const TEST_RSA_JWK_N: &str = "3gLcmjiy95xrcxtqLpkWmnt6b1nL3G97ijs8t0lsCOaMWpbofK1HhBX57sWpvCdDpa1uhG7zyAv0z_d7z4Ox-6oWFwWE8SBh3U6xqlOZ0pNClBKpp0Ja83O4EvR6dEfhn6R4aEKPCEHfjGlyMFiKfpPn8GTJPzJxXxDqv6xhOhbYU8Z5AiQXfTCn8HyKWjW92URqlvURaynwZkgVO-4wQMbuMexYdEtX8KfOmx17c4z9lRMkLviQ9AH-4s6QoRxdq0a7rsKl-bvpn085lqFcCr1Aq2vbsSLRyjkTNyMbRsI0PAzqCLZy53Vj04nKSXMR5pyqZuLVUQNXLw8hE2tp0Q";
const TEST_RSA_JWK_E: &str = "AQAB";

struct MockOpenAi {
    base_url: String,
    keypair: RsaKeyPair,
    expected_nonce: Mutex<String>,
    expected_challenge: Mutex<String>,
    refresh_count: Mutex<u32>,
    revoked_tokens: Mutex<Vec<String>>,
    last_responses_body: Mutex<Option<Value>>,
    force_usage_limit: Mutex<bool>,
}

impl MockOpenAi {
    fn sign_id_token(&self, client_id: &str, nonce: &str, email: &str) -> String {
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header = b64.encode(json!({"alg": "RS256", "kid": "test-k1", "typ": "JWT"}).to_string());
        let now = chrono::Utc::now().timestamp();
        let payload = b64.encode(
            json!({
                "iss": self.base_url,
                "sub": "user_alex_001",
                "aud": client_id,
                "nonce": nonce,
                "email": email,
                "iat": now,
                "exp": now + 3600,
            })
            .to_string(),
        );
        let signing_input = format!("{header}.{payload}");
        let mut sig = vec![0u8; self.keypair.public().modulus_len()];
        self.keypair
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signing_input.as_bytes(),
                &mut sig,
            )
            .unwrap();
        format!("{signing_input}.{}", b64.encode(&sig))
    }

    fn jwks(&self) -> Value {
        json!({
            "keys": [{
                "kty": "RSA",
                "kid": "test-k1",
                "alg": "RS256",
                "use": "sig",
                "n": TEST_RSA_JWK_N,
                "e": TEST_RSA_JWK_E,
            }]
        })
    }
}

fn parse_form(s: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for pair in s.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            m.insert(percent_decode(k), percent_decode(v));
        }
    }
    m
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn mock_openai_handler(
    State(mock): State<Arc<MockOpenAi>>,
    req: Request,
) -> axum::response::Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let auth_hdr = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();

    match (method.as_str(), path.as_str()) {
        ("GET", "/.well-known/jwks.json") => axum::Json(mock.jwks()).into_response(),
        ("GET", "/.well-known/openid-configuration") => axum::Json(json!({
            "issuer": mock.base_url,
            "revocation_endpoint": format!("{}/oauth/revoke", mock.base_url),
        }))
        .into_response(),
        ("POST", "/api/accounts/oauth/token") => {
            let form = parse_form(&text);
            let grant = form.get("grant_type").map(String::as_str).unwrap_or("");
            if grant == "authorization_code" {
                assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_test_1"));
                assert_eq!(
                    form.get("resource").map(String::as_str),
                    Some("https://api.openai.com/v1")
                );
                let verifier = form.get("code_verifier").unwrap();
                let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
                    .encode(Sha256::digest(verifier.as_bytes()));
                assert_eq!(challenge, *mock.expected_challenge.lock().unwrap());
                let nonce = mock.expected_nonce.lock().unwrap().clone();
                let id_token = mock.sign_id_token("oaiapp_test_1", &nonce, "alex@example.com");
                axum::Json(json!({
                    "id_token": id_token,
                    "access_token": "siwc_access_v1",
                    "refresh_token": "siwc_refresh_v1",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
                }))
                .into_response()
            } else if grant == "refresh_token" {
                assert_eq!(form.get("client_id").map(String::as_str), Some("oaiapp_test_1"));
                assert_eq!(
                    form.get("refresh_token").map(String::as_str),
                    Some("siwc_refresh_v1")
                );
                assert!(
                    !form.contains_key("scope"),
                    "refresh grant must omit scope per OpenAI SIWC spec"
                );
                *mock.refresh_count.lock().unwrap() += 1;
                axum::Json(json!({
                    "access_token": "siwc_access_v2",
                    "refresh_token": "siwc_refresh_v2",
                    "token_type": "Bearer",
                    "expires_in": 3600,
                    "scope": "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"
                }))
                .into_response()
            } else {
                (StatusCode::BAD_REQUEST, axum::Json(json!({"error": "unsupported_grant_type"})))
                    .into_response()
            }
        }
        ("POST", "/oauth/revoke") => {
            let form = parse_form(&text);
            if let Some(tok) = form.get("token") {
                mock.revoked_tokens.lock().unwrap().push(tok.clone());
            }
            StatusCode::OK.into_response()
        }
        ("GET", "/v1/models") => {
            assert!(auth_hdr == "Bearer siwc_access_v1" || auth_hdr == "Bearer siwc_access_v2");
            axum::Json(json!({
                "models": [
                    {"slug": "gpt-6.1-sol", "display_name": "GPT-6.1 Sol", "visibility": "list"},
                    {"slug": "internal-hidden", "display_name": "Hidden", "visibility": "hide"}
                ]
            }))
            .into_response()
        }
        ("POST", "/v1/responses") => {
            assert!(
                auth_hdr == "Bearer siwc_access_v1" || auth_hdr == "Bearer siwc_access_v2",
                "unexpected auth header: {auth_hdr}"
            );
            let body: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["store"], false, "SIWC requires store=false: {body}");
            assert_eq!(body["stream"], true, "SIWC requires stream=true: {body}");
            for forbidden in ["temperature", "top_p", "max_output_tokens", "max_tokens", "metadata"] {
                assert!(
                    body.get(forbidden).is_none(),
                    "SIWC must omit excluded field {forbidden}: {body}"
                );
            }
            *mock.last_responses_body.lock().unwrap() = Some(body);

            let sse = if *mock.force_usage_limit.lock().unwrap() {
                format!(
                    "event: response.failed\ndata: {}\n\n",
                    json!({
                        "type": "response.failed",
                        "response": {
                            "error": {
                                "code": "subscription_sharing_usage_limit_exceeded",
                                "message": "Weekly app limit reached"
                            }
                        }
                    })
                )
            } else {
                let tag = if auth_hdr.ends_with("v2") { "refreshed" } else { "initial" };
                format!(
                    "event: response.output_text.delta\ndata: {}\n\n\
                     event: response.output_text.delta\ndata: {}\n\n\
                     event: response.completed\ndata: {}\n\n",
                    json!({"type": "response.output_text.delta", "delta": "Hello "}),
                    json!({"type": "response.output_text.delta", "delta": tag}),
                    json!({
                        "type": "response.completed",
                        "response": {
                            "status": "completed",
                            "usage": {"input_tokens": 11, "output_tokens": 4}
                        }
                    })
                )
            };
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                sse,
            )
                .into_response()
        }
        _ => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

async fn api_call(
    router: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    for (k, v) in extra_headers {
        b = b.header(*k, *v);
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
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[tokio::test]
async fn openai_siwc_end_to_end_oauth_responses_refresh_and_signout() {
    let dir = std::env::temp_dir().join(format!("hs-siwc-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let der = base64::engine::general_purpose::STANDARD
        .decode(TEST_RSA_PKCS8_B64)
        .unwrap();
    let keypair = RsaKeyPair::from_der(&der).unwrap();

    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    let mock_base = format!("http://{mock_addr}");
    let mock = Arc::new(MockOpenAi {
        base_url: mock_base.clone(),
        keypair,
        expected_nonce: Mutex::new(String::new()),
        expected_challenge: Mutex::new(String::new()),
        refresh_count: Mutex::new(0),
        revoked_tokens: Mutex::new(Vec::new()),
        last_responses_body: Mutex::new(None),
        force_usage_limit: Mutex::new(false),
    });
    let m2 = mock.clone();
    tokio::spawn(async move {
        axum::serve(
            mock_listener,
            axum::Router::new().fallback(mock_openai_handler).with_state(m2),
        )
        .await
        .unwrap();
    });

    let db = dir.join("home.db");
    let store = Store::open(&db).unwrap();
    store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    store
        .put_setting("openai_siwc_auth_base", &mock_base)
        .unwrap();
    store
        .put_setting("openai_siwc_api_base", &format!("{mock_base}/v1"))
        .unwrap();
    let admin = store
        .start_session("people/alex", Some("admin-test"))
        .unwrap()
        .token;

    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let app = homestead_hub::router_shared(hub.clone());

    // 1. Start Sign in with ChatGPT (first-time dynamic registration).
    let (st, started) = api_call(
        &app,
        "POST",
        "/v1/homestead/ai-settings/openai-signin:start",
        Some(&admin),
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{started}");
    let auth_url = started["authorize_url"].as_str().unwrap().to_string();
    let callback_url = started["callback_url"].as_str().unwrap().to_string();
    assert!(
        callback_url.starts_with("http://127.0.0.1:") && callback_url.ends_with("/auth/callback"),
        "callback must be strict 127.0.0.1 loopback: {callback_url}"
    );
    let q_str = auth_url.split_once('?').unwrap().1;
    let params = parse_form(q_str);
    assert_eq!(params.get("client_id").map(String::as_str), Some("dynamic_agent_client"));
    assert_eq!(params.get("agent_name_hint").map(String::as_str), Some("Homestead"));
    let host_id = params.get("ext_agent_host_id").unwrap().clone();
    assert!(host_id.starts_with("urn:uuid:"), "{host_id}");
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    assert!(params
        .get("scope")
        .unwrap()
        .contains("chatgpt.tokens.use.direct"));

    *mock.expected_nonce.lock().unwrap() = params.get("nonce").unwrap().clone();
    *mock.expected_challenge.lock().unwrap() = params.get("code_challenge").unwrap().clone();
    let state_param = params.get("state").unwrap().clone();

    // 2. Simulate OpenAI redirecting the browser back to Homestead's 127.0.0.1 callback.
    let cb = format!(
        "{callback_url}?code=auth_code_xyz&state={state_param}&client_id=oaiapp_test_1"
    );
    let cb_resp = tokio::task::spawn_blocking(move || ureq::get(&cb).call().unwrap().into_string().unwrap())
        .await
        .unwrap();
    assert!(cb_resp.contains("Connected"), "{cb_resp}");

    // Poll until background callback task finishes saving credentials.
    let mut siwc = Value::Null;
    for _ in 0..50 {
        let (st, v) = api_call(
            &app,
            "GET",
            "/v1/homestead/ai-settings/openai-signin",
            Some(&admin),
            &[],
            None,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        if v["connected"] == true {
            siwc = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(siwc["connected"], true, "{siwc}");
    assert_eq!(siwc["sharing_enabled"], true, "{siwc}");
    assert_eq!(siwc["active_profile"]["email"], "alex@example.com");
    assert!(!siwc.to_string().contains("siwc_access_v1"), "access token must never leak");
    assert!(!siwc.to_string().contains("siwc_refresh_v1"), "refresh token must never leak");

    // Verify 0o600 permissions on <db>.ai-secrets sidecar.
    let secrets_path = dir.join("home.db.ai-secrets");
    assert!(secrets_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secrets_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // 3. Model discovery returns only visibility == "list" models.
    let (st, models) = api_call(
        &app,
        "GET",
        "/v1/homestead/ai-settings/cloud-models?provider=openai&auth_mode=chatgpt_signin",
        Some(&admin),
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{models}");
    assert_eq!(models["source"], "live");
    assert_eq!(models["models"].as_array().unwrap().len(), 1);
    assert_eq!(models["models"][0]["id"], "gpt-6.1-sol");

    // 4. Configure Homestead AI to use OpenAI with auth_mode="chatgpt_signin" and run inference!
    let (st, patched) = api_call(
        &app,
        "PATCH",
        "/v1/homestead/ai-settings",
        Some(&admin),
        &[],
        Some(json!({
            "mode": "cloud",
            "cloud_provider": { "kind": "openai", "auth_mode": "chatgpt_signin" },
            "tiers": { "fast": { "provider": "cloud", "model": "gpt-6.1-sol" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{patched}");
    assert_eq!(patched["cloud_provider"]["auth_mode"], "chatgpt_signin");

    let (st, caps) = api_call(&app, "GET", "/v1/ai/capabilities", Some(&admin), &[], None).await;
    assert_eq!(st, StatusCode::OK, "{caps}");
    assert_eq!(caps["available"], true);
    assert_eq!(caps["tiers"]["fast"], true);

    let (st, gen) = api_call(
        &app,
        "POST",
        "/v1/ai:generate",
        Some(&admin),
        &[],
        Some(json!({ "prompt": "Say hello", "system": "Be brief", "tier": "fast" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gen}");
    assert_eq!(gen["text"], "Hello initial");
    assert_eq!(gen["usage"]["input_tokens"], 11);
    assert_eq!(gen["usage"]["output_tokens"], 4);

    // 5. Force access-token expiry -> next call transparently refreshes with rotating token!
    hub.store
        .update_chatgpt_auth(|a| {
            a.active_profile_mut().unwrap().expires_at = 1;
        })
        .unwrap();
    let (st, gen2) = api_call(
        &app,
        "POST",
        "/v1/ai:generate",
        Some(&admin),
        &[],
        Some(json!({ "prompt": "Say hello again", "tier": "fast" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{gen2}");
    assert_eq!(gen2["text"], "Hello refreshed");
    assert_eq!(*mock.refresh_count.lock().unwrap(), 1);

    // 6. ChatGPT plan usage limit error surfaces as 429 with Settings → Usage guidance.
    *mock.force_usage_limit.lock().unwrap() = true;
    let (st, limited) = api_call(
        &app,
        "POST",
        "/v1/ai:generate",
        Some(&admin),
        &[],
        Some(json!({ "prompt": "Over limit", "tier": "fast" })),
    )
    .await;
    assert_eq!(st, StatusCode::TOO_MANY_REQUESTS, "{limited}");
    assert_eq!(limited["code"], "quota_exceeded");
    assert!(limited["detail"]
        .as_str()
        .unwrap()
        .contains("ChatGPT Settings"));

    // 7. Sign out revokes the rotated refresh token, clears tokens, and retains client_id + host_id.
    let (st, out) = api_call(
        &app,
        "POST",
        "/v1/homestead/ai-settings/openai-signin:signOut",
        Some(&admin),
        &[],
        Some(json!({})),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{out}");
    assert_eq!(out["connected"], false);
    assert_eq!(out["remote_revoked"], true);
    assert_eq!(*mock.revoked_tokens.lock().unwrap(), vec!["siwc_refresh_v2"]);

    // Starting sign-in again for the retained profile reuses oaiapp_test_1 and omits agent_name_hint!
    let (st, reauth) = api_call(
        &app,
        "POST",
        "/v1/homestead/ai-settings/openai-signin:start",
        Some(&admin),
        &[],
        Some(json!({ "profile_id": "oaiapp_test_1" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{reauth}");
    let reauth_params = parse_form(reauth["authorize_url"].as_str().unwrap().split_once('?').unwrap().1);
    assert_eq!(reauth_params.get("client_id").map(String::as_str), Some("oaiapp_test_1"));
    assert!(!reauth_params.contains_key("agent_name_hint"));
    assert_eq!(reauth_params.get("ext_agent_host_id").map(String::as_str), Some(host_id.as_str()));

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn per_provider_api_keys_stay_isolated_for_openai_claude_and_gemini() {
    let dir = std::env::temp_dir().join(format!("hs-aikeys-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("home.db");
    let store = Store::open(&db).unwrap();
    store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let admin = store
        .start_session("people/alex", Some("admin-test"))
        .unwrap()
        .token;
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "http://localhost:8787".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let app = homestead_hub::router_shared(hub.clone());

    for (kind, key, model) in [
        ("anthropic", "sk-ant-secret-1", "claude-haiku-4-5"),
        ("gemini", "AIza-gemini-secret-2", "gemini-2.5-flash"),
        ("openai", "sk-openai-secret-3", "gpt-4o-mini"),
    ] {
        let (st, v) = api_call(
            &app,
            "PATCH",
            "/v1/homestead/ai-settings",
            Some(&admin),
            &[],
            Some(json!({
                "mode": "cloud",
                "cloud_provider": { "kind": kind, "auth_mode": "api_key", "api_key": key },
                "tiers": { "fast": { "provider": "cloud", "model": model } }
            })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["cloud_provider"]["has_api_key"], true);
        assert!(!v.to_string().contains(key), "API key must never echo back");
    }

    // Switching back to Claude without re-entering a key keeps Claude's saved key intact!
    let (st, v) = api_call(
        &app,
        "PATCH",
        "/v1/homestead/ai-settings",
        Some(&admin),
        &[],
        Some(json!({
            "mode": "cloud",
            "cloud_provider": { "kind": "anthropic", "auth_mode": "api_key" },
            "tiers": { "fast": { "provider": "cloud", "model": "claude-haiku-4-5" } }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["cloud_provider"]["has_api_key"], true);
    assert_eq!(
        v["configured_key_providers"],
        json!(["anthropic", "gemini", "openai"])
    );
    assert_eq!(
        hub.store.ai_provider_api_key("anthropic").unwrap().as_deref(),
        Some("sk-ant-secret-1")
    );
    assert_eq!(
        hub.store.ai_provider_api_key("gemini").unwrap().as_deref(),
        Some("AIza-gemini-secret-2")
    );
    assert_eq!(
        hub.store.ai_provider_api_key("openai").unwrap().as_deref(),
        Some("sk-openai-secret-3")
    );

    // Non-openai providers cannot select chatgpt_signin auth_mode.
    let (st, bad) = api_call(
        &app,
        "PATCH",
        "/v1/homestead/ai-settings",
        Some(&admin),
        &[],
        Some(json!({
            "mode": "cloud",
            "cloud_provider": { "kind": "anthropic", "auth_mode": "chatgpt_signin" }
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");

    std::fs::remove_dir_all(&dir).ok();
}

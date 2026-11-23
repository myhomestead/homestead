//! The front door end to end: a relay, a hub that dials out to it over pinned
//! TLS, and visitors who reach the hub through the relay — plus security tests
//! for fingerprint verification, data-channel auth, open-redirect blocking,
//! relay rate limiting, and IP-aware hub auth rate limiting.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use homestead_core::Store;
use homestead_relay::{
    hub_tls_config, read_line, relay_server_name, signed_message, Config as RelayConfig, Limits,
    Relay,
};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

/// Development certificates are self-signed, so the test client accepts
/// any certificate. Real visitors check the Let's Encrypt one.
#[derive(Debug)]
struct AnyCert;

impl ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

async fn https(
    addr: std::net::SocketAddr,
    host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> std::io::Result<String> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(AnyCert))
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = TcpStream::connect(addr).await?;
    let mut tls = connector
        .connect(ServerName::try_from(host.to_string()).unwrap(), tcp)
        .await?;
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    let _ = tls.read_to_string(&mut out).await;
    Ok(out)
}

async fn plain_raw(addr: std::net::SocketAddr, raw: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    let _ = tcp.write_all(raw.as_bytes()).await;
    let mut out = String::new();
    let _ = tcp.read_to_string(&mut out).await;
    out
}

async fn plain(addr: std::net::SocketAddr, host: &str, path: &str) -> String {
    plain_raw(
        addr,
        &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"),
    )
    .await
}

#[tokio::test]
async fn visitors_reach_the_hub_through_the_front_door() {
    let dir = std::env::temp_dir().join(format!("hs-fd-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    // The relay.
    let relay = Relay::new(RelayConfig::simple("front.test", dir.join("names.json"))).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (hubs_addr, tls_addr, http_addr) = (
        hubs.local_addr().unwrap(),
        tls.local_addr().unwrap(),
        http.local_addr().unwrap(),
    );
    tokio::spawn(relay.clone().serve_hubs(hubs));
    tokio::spawn(relay.clone().serve_tls(tls));
    tokio::spawn(relay.clone().serve_http(http));

    // A Homestead with the front door on, pinning the relay's TLS fingerprint.
    let db = dir.join("home.db").to_string_lossy().into_owned();
    {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store.put_setting("remote_access", "relay").unwrap();
        store
            .put_setting(
                "front_door",
                &json!({
                    "relay": hubs_addr.to_string(),
                    "name": "ellis",
                    "domain": "front.test",
                    "certificates": "self-signed",
                    "fingerprint": relay.fingerprint(),
                })
                .to_string(),
            )
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();
    assert_eq!(running.origin, "https://ellis.front.test");

    for _ in 0..100 {
        if relay.connected() == ["ellis"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(relay.connected(), ["ellis"]);

    // Over TLS, through the relay, to the hub.
    let res = https(tls_addr, "ellis.front.test", "GET", "/v1/homestead", None)
        .await
        .unwrap();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    assert!(
        res.to_lowercase()
            .contains("strict-transport-security: max-age=31536000; includesubdomains"),
        "expected HSTS header on HTTPS front-door response: {res}"
    );
    let body: Value = serde_json::from_str(res.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["display_name"], "Ellis Homestead");
    assert_eq!(body["front_door"]["status"]["state"], "connected");
    assert_eq!(body["front_door"]["origin"], "https://ellis.front.test");

    // Localhost HTTP does NOT receive HSTS so desktop access stays plain HTTP.
    {
        let mut s = TcpStream::connect(running.addr).await.unwrap();
        s.write_all(b"GET /v1/homestead HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(
            !out.to_lowercase().contains("strict-transport-security"),
            "localhost must not get HSTS: {out}"
        );
    }

    // The relay says the visitor is local here, but the front door is never
    // "this computer": local sign-in stays shut.
    let res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:localSignIn",
        Some(json!({"key": running.local_key})),
    )
    .await
    .unwrap();
    assert!(res.starts_with("HTTP/1.1 403"), "{res}");
    assert!(res.contains("only works on this computer"), "{res}");

    // Plain HTTP goes to HTTPS, apart from ACME challenges.
    let res = plain(http_addr, "ellis.front.test", "/v1/homestead?x=1").await;
    assert!(res.starts_with("HTTP/1.1 301"), "{res}");
    assert!(
        res.to_lowercase()
            .contains("location: https://ellis.front.test/v1/homestead?x=1"),
        "{res}"
    );
    let res = plain(
        http_addr,
        "ellis.front.test",
        "/.well-known/acme-challenge/nope",
    )
    .await;
    assert!(res.starts_with("HTTP/1.1 404"), "{res}");
    let res = plain(http_addr, "nobody.front.test", "/").await;
    assert!(res.starts_with("HTTP/1.1 503"), "{res}");

    // Open-redirect and malformed Host attacks on port 80 are refused.
    for attack in [
        "GET / HTTP/1.1\r\nHost: evil.com/?x=.ellis.front.test\r\nConnection: close\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: evil.com@.ellis.front.test\r\nConnection: close\r\n\r\n",
        "GET / HTTP/1.1\r\nHost: ellis.front.test\r\nHost: evil.com\r\nConnection: close\r\n\r\n",
        "GET //evil.com HTTP/1.1\r\nHost: ellis.front.test\r\nConnection: close\r\n\r\n",
    ] {
        let res = plain_raw(http_addr, attack).await;
        assert!(
            !res.to_lowercase().contains("location: https://evil.com")
                && !res.starts_with("HTTP/1.1 301"),
            "port 80 redirect attack was not blocked: {res}"
        );
    }

    // No certificate for names that aren't this Homestead's.
    assert!(
        https(tls_addr, "chores.apps.ellis.front.test", "GET", "/", None)
            .await
            .is_err()
    );

    // Plain TCP (non-TLS) on the hub port is rejected.
    {
        let mut raw = TcpStream::connect(hubs_addr).await.unwrap();
        let _ = raw.write_all(b"{\"hello\":1}\n").await;
        let mut buf = [0u8; 64];
        let n = raw.read(&mut buf).await.unwrap_or(0);
        assert!(
            !String::from_utf8_lossy(&buf[..n]).contains("challenge"),
            "hub port must require TLS"
        );
    }

    // Someone else can't take the name even over TLS.
    let connector = tokio_rustls::TlsConnector::from(Arc::new(
        hub_tls_config(relay.fingerprint()).unwrap(),
    ));
    let other = SigningKey::from_bytes(&[7u8; 32]);
    let tcp = TcpStream::connect(hubs_addr).await.unwrap();
    let tls_conn = connector.connect(relay_server_name(), tcp).await.unwrap();
    let (r, mut w) = tokio::io::split(tls_conn);
    let mut r = BufReader::new(r);
    w.write_all(b"{\"hello\":1}\n").await.unwrap();
    let challenge = read_line(&mut r).await.unwrap()["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let claim = json!({
        "name": "ellis",
        "public_key": b64(other.verifying_key().as_bytes()),
        "signature": b64(&other.sign(signed_message(&challenge, "ellis").as_bytes()).to_bytes()),
    });
    w.write_all(format!("{claim}\n").as_bytes()).await.unwrap();
    let answer = read_line(&mut r).await.unwrap();
    assert!(
        answer["error"]
            .as_str()
            .unwrap()
            .contains("belongs to another"),
        "{answer}"
    );
    assert_eq!(relay.connected(), ["ellis"]);

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn hub_refuses_relay_with_wrong_fingerprint() {
    let dir = std::env::temp_dir().join(format!("hs-fd-fp-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let relay = Relay::new(RelayConfig::simple("front.test", dir.join("names.json"))).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hubs_addr = hubs.local_addr().unwrap();
    tokio::spawn(relay.clone().serve_hubs(hubs));

    let wrong_fp = "0".repeat(64);
    assert_ne!(wrong_fp, relay.fingerprint());
    let db = dir.join("home.db").to_string_lossy().into_owned();
    {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store.put_setting("remote_access", "relay").unwrap();
        store
            .put_setting(
                "front_door",
                &json!({
                    "relay": hubs_addr.to_string(),
                    "name": "ellis",
                    "domain": "front.test",
                    "certificates": "self-signed",
                    "fingerprint": wrong_fp,
                })
                .to_string(),
            )
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();

    // Wait for the hub's first connection attempt to fail TLS verification.
    let mut status = Value::Null;
    for _ in 0..100 {
        let mut s = TcpStream::connect(running.addr).await.unwrap();
        s.write_all(b"GET /v1/homestead HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        if let Some(body) = out.split("\r\n\r\n").nth(1) {
            if let Ok(v) = serde_json::from_str::<Value>(body) {
                if v["front_door"]["status"]["state"] == "error" {
                    status = v["front_door"]["status"].clone();
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status["state"], "error", "{status}");
    assert!(
        status["error"]
            .as_str()
            .unwrap_or("")
            .contains("TLS verification failed"),
        "{status}"
    );
    assert!(relay.connected().is_empty());

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn data_connection_requires_session_auth_and_preserves_pending_visitor() {
    let dir = std::env::temp_dir().join(format!("hs-fd-auth-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let relay = Relay::new(RelayConfig::simple("front.test", dir.join("names.json"))).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (hubs_addr, http_addr) = (hubs.local_addr().unwrap(), http.local_addr().unwrap());
    tokio::spawn(relay.clone().serve_hubs(hubs));
    tokio::spawn(relay.clone().serve_http(http));

    // Register a hub manually so we can control data dial-back timing.
    let connector = tokio_rustls::TlsConnector::from(Arc::new(
        hub_tls_config(relay.fingerprint()).unwrap(),
    ));
    let tcp = TcpStream::connect(hubs_addr).await.unwrap();
    let tls_conn = connector.connect(relay_server_name(), tcp).await.unwrap();
    let (r, mut w) = tokio::io::split(tls_conn);
    let mut r = BufReader::new(r);
    w.write_all(b"{\"hello\":1}\n").await.unwrap();
    let challenge = read_line(&mut r).await.unwrap()["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let key = SigningKey::from_bytes(&[5u8; 32]);
    let sig = key.sign(signed_message(&challenge, "ellis").as_bytes());
    let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
    let claim = json!({
        "name": "ellis",
        "public_key": b64(key.verifying_key().as_bytes()),
        "signature": b64(&sig.to_bytes()),
    });
    w.write_all(format!("{claim}\n").as_bytes()).await.unwrap();
    let ok = read_line(&mut r).await.unwrap();
    let session_key = ok["session_key"].as_str().unwrap().to_string();

    // Visitor connects on port 80; hub receives {"open": id}.
    let visitor = tokio::spawn(async move { plain(http_addr, "ellis.front.test", "/hi").await });
    let open = read_line(&mut r).await.unwrap();
    let id = open["open"].as_str().unwrap().to_string();

    // Attacker tries to claim the pending visitor without valid auth.
    let bad_tcp = TcpStream::connect(hubs_addr).await.unwrap();
    let mut bad_tls = connector
        .connect(relay_server_name(), bad_tcp)
        .await
        .unwrap();
    bad_tls
        .write_all(format!("{}\n", json!({"data": id, "auth": "wrong"})).as_bytes())
        .await
        .unwrap();
    let mut buf = [0u8; 64];
    let n = bad_tls.read(&mut buf).await.unwrap_or(0);
    assert_eq!(n, 0, "unauthenticated data claim must be closed");

    // Legitimate hub can STILL claim the pending visitor with the right auth tag.
    let good_tcp = TcpStream::connect(hubs_addr).await.unwrap();
    let mut good_tls = connector
        .connect(relay_server_name(), good_tcp)
        .await
        .unwrap();
    let auth = homestead_relay::data_auth(&session_key, &id);
    good_tls
        .write_all(format!("{}\n", json!({"data": id, "auth": auth})).as_bytes())
        .await
        .unwrap();
    let mut conn = BufReader::new(good_tls);
    let header = read_line(&mut conn).await.unwrap();
    assert_eq!(header["port"], 80);
    conn.get_mut()
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .await
        .unwrap();
    conn.get_mut().shutdown().await.unwrap();
    let response = visitor.await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn relay_enforces_per_ip_rate_limit() {
    let dir = std::env::temp_dir().join(format!("hs-fd-rl-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let mut cfg = RelayConfig::simple("front.test", dir.join("names.json"));
    cfg.limits = Limits {
        max_conns_per_ip_per_minute: 3,
        ..Limits::default()
    };
    let relay = Relay::new(cfg).unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr = http.local_addr().unwrap();
    tokio::spawn(relay.clone().serve_http(http));

    // First 3 connections get a normal HTTP 503 response.
    for i in 0..3 {
        let res = plain(http_addr, "nobody.front.test", "/").await;
        assert!(res.starts_with("HTTP/1.1 503"), "attempt {i}: {res}");
    }
    // 4th connection within the minute is dropped immediately.
    let res = plain(http_addr, "nobody.front.test", "/").await;
    assert!(res.is_empty(), "expected rate-limited drop, got: {res}");

    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn hub_auth_rate_limit_is_isolated_per_client_ip() {
    let store = Store::open_in_memory().unwrap();
    store
        .complete_setup("Ellis Homestead", "alex", "Alex")
        .unwrap();
    let hub = homestead_hub::Hub::new(
        store,
        homestead_hub::Config {
            origin: "https://ellis.front.test".into(),
            setup_code: None,
            sandbox: None,
            local_key: None,
        },
    )
    .unwrap();
    let router = homestead_hub::router(hub);

    async fn send(router: axum::Router, ip: &str) -> axum::http::StatusCode {
        let mut req = axum::http::Request::builder()
            .method("POST")
            .uri("/v1/sessions:startPasskeySignIn")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(r#"{"person":"people/alex"}"#))
            .unwrap();
        req.extensions_mut()
            .insert(homestead_hub::frontdoor::FrontDoorClient(format!(
                "{ip}:50000"
            )));
        router.oneshot(req).await.unwrap().status()
    }

    // Attacker IP exhausts its 10 tries.
    for _ in 0..10 {
        let s = send(router.clone(), "203.0.113.10").await;
        assert_eq!(s, axum::http::StatusCode::PRECONDITION_FAILED);
    }
    assert_eq!(
        send(router.clone(), "203.0.113.10").await,
        axum::http::StatusCode::TOO_MANY_REQUESTS
    );

    // Family member from a different IP is NOT locked out!
    assert_eq!(
        send(router.clone(), "198.51.100.22").await,
        axum::http::StatusCode::PRECONDITION_FAILED
    );
}

#[tokio::test]
async fn shared_front_door_connects_live_with_one_paste_uri_and_invite_code() {
    let dir = std::env::temp_dir().join(format!("hs-fd-sh-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    // Shared relay gated by an invite code.
    let mut cfg = RelayConfig::simple("shared.test", dir.join("names.json"));
    cfg.invite_code = Some("welcome-family".into());
    let relay = Relay::new(cfg).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (hubs_addr, tls_addr) = (hubs.local_addr().unwrap(), tls.local_addr().unwrap());
    tokio::spawn(relay.clone().serve_hubs(hubs));
    tokio::spawn(relay.clone().serve_tls(tls));

    // Hub starts in LOCAL mode with no front door configured.
    let db = dir.join("home.db").to_string_lossy().into_owned();
    let admin = {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store
            .start_session("people/alex", Some("test"))
            .unwrap()
            .token
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();

    async fn call_local(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        token: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        s.write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                .as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let v = out
            .split("\r\n\r\n")
            .nth(1)
            .and_then(|b| serde_json::from_str(b).ok())
            .unwrap_or(Value::Null);
        (out[9..12].parse().unwrap(), v)
    }

    // Wrong invite code fails cleanly and leaves the Homestead in local mode.
    let bad_uri = format!(
        "homestead-relay://{hubs_addr}?fp={}&domain=shared.test&invite=wrong",
        relay.fingerprint()
    );
    let (status, _) = call_local(
        running.addr,
        "POST",
        "/v1/homestead/front-door:setUp",
        &admin,
        Some(json!({
            "provider": "shared",
            "connect_uri": bad_uri,
            "name": "ellis",
            "certificates": "self-signed",
        })),
    )
    .await;
    assert_eq!(status, 200);
    let mut job = Value::Null;
    for _ in 0..100 {
        let (_, v) = call_local(running.addr, "GET", "/v1/homestead/front-door", &admin, None).await;
        if v["job"]["state"] != "running" {
            job = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(job["job"]["state"], "failed", "{job}");
    assert_eq!(job["kind"], Value::Null);
    assert!(relay.connected().is_empty());

    // Valid one-paste connect string activates LIVE without restarting!
    let uri = relay.connect_uri(&hubs_addr.to_string());
    let (status, _) = call_local(
        running.addr,
        "POST",
        "/v1/homestead/front-door:setUp",
        &admin,
        Some(json!({
            "provider": "shared",
            "connect_uri": uri,
            "name": "ellis",
            "certificates": "self-signed",
        })),
    )
    .await;
    assert_eq!(status, 200);
    for _ in 0..100 {
        let (_, v) = call_local(running.addr, "GET", "/v1/homestead/front-door", &admin, None).await;
        if v["job"]["state"] != "running" {
            job = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(job["job"]["state"], "done", "{job}");
    assert_eq!(job["job"]["restart_needed"], false, "{job}");
    assert_eq!(job["active_origin"], "https://ellis.shared.test");
    assert_eq!(relay.connected(), ["ellis"]);

    // A visitor reaches the running hub immediately over TLS through the shared relay.
    let res = https(tls_addr, "ellis.shared.test", "GET", "/v1/homestead", None)
        .await
        .unwrap();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");

    // Removing it disconnects and reverts origin to localhost live.
    let (status, _) = call_local(
        running.addr,
        "POST",
        "/v1/homestead/front-door:remove",
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200);
    let (_, after) = call_local(running.addr, "GET", "/v1/homestead/front-door", &admin, None).await;
    assert_eq!(after["active_origin"], running.local);

    std::fs::remove_dir_all(&dir).ok();
}

async fn https_with_host(
    addr: std::net::SocketAddr,
    sni_host: &str,
    http_host: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> std::io::Result<String> {
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(AnyCert))
    .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = TcpStream::connect(addr).await?;
    let mut tls = connector
        .connect(ServerName::try_from(sni_host.to_string()).unwrap(), tcp)
        .await?;
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {http_host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    tls.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    let _ = tls.read_to_string(&mut out).await;
    Ok(out)
}

#[tokio::test]
async fn front_door_security_audit_hardening() {
    let dir = std::env::temp_dir().join(format!("hs-audit-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let relay = Relay::new(RelayConfig::simple("front.test", dir.join("names.json"))).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (hubs_addr, tls_addr) = (hubs.local_addr().unwrap(), tls.local_addr().unwrap());
    tokio::spawn(relay.clone().serve_hubs(hubs));
    tokio::spawn(relay.clone().serve_tls(tls));

    let db = dir.join("home.db").to_string_lossy().into_owned();
    let admin = {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store.put_setting("remote_access", "relay").unwrap();
        store
            .put_setting(
                "front_door",
                &json!({
                    "relay": hubs_addr.to_string(),
                    "name": "ellis",
                    "domain": "front.test",
                    "certificates": "self-signed",
                    "fingerprint": relay.fingerprint(),
                })
                .to_string(),
            )
            .unwrap();
        store
            .start_session("people/alex", Some("admin-test"))
            .unwrap()
            .token
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let running = homestead_hub::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();

    for _ in 0..100 {
        if relay.connected() == ["ellis"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(relay.connected(), ["ellis"]);

    async fn local_call(
        addr: std::net::SocketAddr,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let body = body.map(|b| b.to_string()).unwrap_or_default();
        let auth = token
            .map(|t| format!("Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        s.write_all(
            format!(
                "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let v = out
            .split("\r\n\r\n")
            .nth(1)
            .and_then(|b| serde_json::from_str(b).ok())
            .unwrap_or(Value::Null);
        (out[9..12].parse().unwrap(), v)
    }

    // 1. Finding #1: Device pairing creation and claiming are blocked over the front door.
    let res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/device-pairings",
        Some(json!({})),
    )
    .await
    .unwrap();
    assert!(res.starts_with("HTTP/1.1 403"), "remote pairing create must be 403: {res}");

    let (st, created) = local_call(
        running.addr,
        "POST",
        "/v1/device-pairings",
        None,
        Some(json!({ "device_name": "Phone" })),
    )
    .await;
    assert_eq!(st, 200, "{created}");
    let pair_id = created["id"].as_str().unwrap();
    let poll_secret = created["poll_secret"].as_str().unwrap();
    let res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        &format!("/v1/device-pairings/{pair_id}:claim"),
        Some(json!({ "poll_secret": poll_secret })),
    )
    .await
    .unwrap();
    assert!(res.starts_with("HTTP/1.1 403"), "remote pairing claim must be 403: {res}");

    // 2. Finding #2: Remote recovery is blocked by default; opt-in enables it and failed attempts alert admins.
    let (st, rk) = local_call(
        running.addr,
        "POST",
        "/v1/homestead:createRecoveryKey",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, 200, "{rk}");
    let recovery_key = rk["recovery_key"].as_str().unwrap().to_string();

    let res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:recover",
        Some(json!({ "recovery_key": recovery_key })),
    )
    .await
    .unwrap();
    assert!(res.starts_with("HTTP/1.1 403"), "remote recovery must be blocked by default: {res}");

    {
        let store = Store::open(&db).unwrap();
        store.put_setting("allow_remote_recovery", "true").unwrap();
    }
    let bad_res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:recover",
        Some(json!({ "recovery_key": "WRONG-KEY-1234" })),
    )
    .await
    .unwrap();
    assert!(bad_res.starts_with("HTTP/1.1 403"), "{bad_res}");
    let (st, notes) = local_call(
        running.addr,
        "GET",
        "/v1/notifications",
        Some(&admin),
        None,
    )
    .await;
    assert_eq!(st, 200, "{notes}");
    assert!(
        notes["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["message"]
                .as_str()
                .unwrap_or("")
                .contains("incorrect recovery key")),
        "failed recovery attempt must notify admins: {notes}"
    );
    let ok_res = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:recover",
        Some(json!({ "recovery_key": recovery_key })),
    )
    .await
    .unwrap();
    assert!(ok_res.starts_with("HTTP/1.1 200"), "opt-in remote recovery should work: {ok_res}");

    // 3. Finding #3: Front-door identity key is stored in 0o600 sidecar, not SQLite settings.
    {
        let store = Store::open(&db).unwrap();
        assert!(
            store
                .setting("front_door_key")
                .unwrap()
                .unwrap_or_default()
                .is_empty(),
            "front_door_key must not remain in SQLite settings"
        );
    }
    let secrets_path = std::path::PathBuf::from(format!("{db}.certs")).join("frontdoor-secrets.json");
    assert!(secrets_path.exists(), "expected sidecar secrets file at {}", secrets_path.display());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&secrets_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "sidecar secrets file must be 0o600");
    }

    // 4. Finding #5: Unauthenticated /v1/homestead over front door redacts internal/topology fields;
    //    startPasskeySignIn returns uniform response; ca.crt is local-only.
    let (st, _) = local_call(
        running.addr,
        "POST",
        "/v1/homestead/lan-https:setUp",
        Some(&admin),
        Some(json!({ "mode": "self_signed", "port": 0 })),
    )
    .await;
    assert_eq!(st, 200);

    let res = https(tls_addr, "ellis.front.test", "GET", "/v1/homestead", None)
        .await
        .unwrap();
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");
    let body: Value = serde_json::from_str(res.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["local_sign_in"], false);
    assert_eq!(body["front_door"]["origin"], "https://ellis.front.test");
    assert_eq!(body["front_door"]["status"]["state"], "connected");
    for secret_key in [
        "lan_ip",
        "lan_origin",
        "lan_https_origin",
        "lan_https",
        "tailscale_origin",
    ] {
        assert!(
            body.get(secret_key).is_none(),
            "unauthenticated front-door /v1/homestead must omit {secret_key}: {body}"
        );
    }
    for fd_key in ["relay", "fingerprint", "caa_record"] {
        assert!(
            body["front_door"].get(fd_key).is_none(),
            "unauthenticated front-door /v1/homestead must omit front_door.{fd_key}: {body}"
        );
    }

    let real_user = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:startPasskeySignIn",
        Some(json!({ "person": "people/alex" })),
    )
    .await
    .unwrap();
    let ghost_user = https(
        tls_addr,
        "ellis.front.test",
        "POST",
        "/v1/sessions:startPasskeySignIn",
        Some(json!({ "person": "people/doesnotexist" })),
    )
    .await
    .unwrap();
    assert!(real_user.starts_with("HTTP/1.1 412"), "{real_user}");
    assert!(ghost_user.starts_with("HTTP/1.1 412"), "{ghost_user}");
    assert_eq!(
        real_user.split("\r\n\r\n").nth(1),
        ghost_user.split("\r\n\r\n").nth(1),
        "remote startPasskeySignIn must not distinguish existing vs nonexistent users"
    );

    let ca_remote = https(
        tls_addr,
        "ellis.front.test",
        "GET",
        "/v1/homestead/lan-https/ca.crt",
        None,
    )
    .await
    .unwrap();
    assert!(ca_remote.starts_with("HTTP/1.1 403"), "ca.crt must be local-only: {ca_remote}");

    // 5. Finding #6: SNI <-> HTTP Host mismatch (and malformed port/userinfo) returns 421.
    for bad_host in ["evil.local", "ellis.front.test:@evil.com"] {
        let mismatch = https_with_host(
            tls_addr,
            "ellis.front.test",
            bad_host,
            "GET",
            "/v1/homestead",
            None,
        )
        .await
        .unwrap();
        assert!(
            mismatch.starts_with("HTTP/1.1 421"),
            "SNI/Host mismatch ({bad_host}) must return 421: {mismatch}"
        );
    }
    let matched_with_port = https_with_host(
        tls_addr,
        "ellis.front.test",
        "ellis.front.test:443",
        "GET",
        "/v1/homestead",
        None,
    )
    .await
    .unwrap();
    assert!(
        matched_with_port.starts_with("HTTP/1.1 200"),
        "matching SNI/Host with :443 should succeed: {matched_with_port}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

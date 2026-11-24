//! End-to-end tests for optional front-door mTLS:
//! - Live `HomesteadClientCertVerifier` through a real `homestead-relay`
//! - Local-only CSR enrollment and browser `.p12` / `.mobileconfig` bundles
//! - Guard against enabling `mtls = required` with 0 active certs or on Cloudflare
//! - Instant revocation (explicit DELETE, OAuth disconnect, and revokeAllAccess)

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::Engine;
use homestead_core::Store;
use homestead_hub::frontdoor::{FrontDoorClient, Settings as FrontDoorSettings};
use homestead_hub::{router_shared, Config, Hub};
use homestead_relay::{Config as RelayConfig, Relay};
use http_body_util::BodyExt;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tower::ServiceExt;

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

async fn https_with_optional_client_cert(
    addr: std::net::SocketAddr,
    host: &str,
    path: &str,
    client_auth: Option<(&str, &str)>,
) -> std::io::Result<String> {
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .dangerous()
    .with_custom_certificate_verifier(Arc::new(AnyCert));

    let config = match client_auth {
        Some((cert_pem, key_pem)) => {
            let chain: Vec<CertificateDer<'static>> =
                CertificateDer::pem_slice_iter(cert_pem.as_bytes())
                    .collect::<Result<_, _>>()
                    .unwrap();
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
            builder.with_client_auth_cert(chain, key).unwrap()
        }
        None => builder.with_no_client_auth(),
    };

    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let tcp = TcpStream::connect(addr).await?;
    let mut tls = connector
        .connect(ServerName::try_from(host.to_string()).unwrap(), tcp)
        .await?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    tls.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    tls.read_to_string(&mut out).await?;
    Ok(out)
}

async fn api_call(
    app: &axum::Router,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
    via_front_door: bool,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(t) = token {
        b = b.header("authorization", format!("Bearer {t}"));
    }
    let body_bytes = match body {
        Some(v) => {
            b = b.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let mut req = b.body(body_bytes).unwrap();
    if via_front_door {
        req.extensions_mut()
            .insert(FrontDoorClient("203.0.113.77".into()));
    }
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

fn make_csr() -> (String, String) {
    let key = rcgen::KeyPair::generate().unwrap();
    let params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    let csr = params.serialize_request(&key).unwrap();
    (csr.pem().unwrap(), key.serialize_pem())
}

#[tokio::test]
async fn relay_front_door_mtls_enforces_and_revokes_live() {
    let dir = std::env::temp_dir().join(format!("hs-mtls-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    // Start relay.
    let relay = Relay::new(RelayConfig::simple("front.test", dir.join("names.json"))).unwrap();
    let hubs = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (hubs_addr, tls_addr) = (hubs.local_addr().unwrap(), tls.local_addr().unwrap());
    let fp = relay.fingerprint().to_string();
    tokio::spawn(relay.clone().serve_hubs(hubs));
    tokio::spawn(relay.clone().serve_tls(tls));
    tokio::spawn(relay.clone().serve_http(http));

    // Start hub with relay front door.
    let store = Store::open_in_memory().unwrap();
    let admin = store.complete_setup("Ellis Homestead", "alex", "Alex").unwrap();
    let hub = Arc::new(
        Hub::new(
            store,
            Config {
                origin: "https://ellis.front.test".into(),
                setup_code: None,
                sandbox: None,
                local_key: None,
            },
        )
        .unwrap(),
    );
    let app = router_shared(hub.clone());
    let settings = FrontDoorSettings {
        kind: "relay".into(),
        relay: hubs_addr.to_string(),
        name: "ellis".into(),
        domain: "front.test".into(),
        certificates: "self-signed".into(),
        fingerprint: fp,
        invite_code: String::new(),
        connect_uri: String::new(),
    };
    hub.store
        .put_setting("front_door", &serde_json::to_string(&settings).unwrap())
        .unwrap();
    let cert_dir = dir.join("certs");
    homestead_hub::frontdoor::start(hub.clone(), app.clone(), settings, cert_dir);

    // Wait for hub to connect to relay.
    for _ in 0..50 {
        if hub.front_door.status()["state"] == "connected" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(hub.front_door.status()["state"], "connected");

    // 1. Default (`mtls = off`): visitor without client cert succeeds.
    let res = https_with_optional_client_cert(tls_addr, "ellis.front.test", "/v1/homestead", None)
        .await
        .expect("mtls off should allow unauthenticated TLS");
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");

    // 2. Enabling `mtls = required` before any cert is enrolled is rejected.
    let (st, err) = api_call(
        &app,
        Method::PATCH,
        "/v1/homestead/front-door",
        Some(&admin.token),
        Some(json!({"mtls": "required"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    // 3. Local CSR enrollment succeeds.
    let (csr_pem, client_key_pem) = make_csr();
    let (st, issued) = api_call(
        &app,
        Method::POST,
        "/v1/sessions/current:issueClientCert",
        Some(&admin.token),
        Some(json!({"csr_pem": csr_pem, "label": "Alex's iPhone"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{issued}");
    let cert_id = issued["cert"]["id"].as_str().unwrap().to_string();
    let cert_pem = issued["cert_pem"].as_str().unwrap().to_string();
    assert!(cert_pem.contains("BEGIN CERTIFICATE"));

    // 4. Enable `mtls = required` locally.
    let (st, fd) = api_call(
        &app,
        Method::PATCH,
        "/v1/homestead/front-door",
        Some(&admin.token),
        Some(json!({"mtls": "required"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{fd}");
    assert_eq!(fd["mtls"], "required");
    assert_eq!(fd["active_client_certs"], 1);

    // 5. Visitor WITHOUT client cert is now rejected at TLS layer.
    let no_cert =
        https_with_optional_client_cert(tls_addr, "ellis.front.test", "/v1/homestead", None).await;
    let blocked = match no_cert {
        Err(_) => true,
        Ok(body) => !body.starts_with("HTTP/1.1 200"),
    };
    assert!(blocked, "expected visitor without client cert to be rejected");

    // 6. Visitor WITH enrolled client cert succeeds and updates last_used_time.
    let ok = https_with_optional_client_cert(
        tls_addr,
        "ellis.front.test",
        "/v1/homestead",
        Some((&cert_pem, &client_key_pem)),
    )
    .await
    .expect("valid client cert should pass mTLS");
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    let rec = hub.store.get_client_cert(&cert_id).unwrap();
    assert!(rec.last_used_time.is_some());

    // 7. Revoking the cert immediately blocks the next TLS handshake.
    let (st, rev) = api_call(
        &app,
        Method::DELETE,
        &format!("/v1/homestead/front-door/client-certs/{cert_id}"),
        Some(&admin.token),
        None,
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{rev}");
    assert_eq!(rev["active"], false);

    let after_revoke = https_with_optional_client_cert(
        tls_addr,
        "ellis.front.test",
        "/v1/homestead",
        Some((&cert_pem, &client_key_pem)),
    )
    .await;
    let blocked_after_revoke = match after_revoke {
        Err(_) => true,
        Ok(body) => !body.starts_with("HTTP/1.1 200"),
    };
    assert!(
        blocked_after_revoke,
        "revoked client cert should be rejected immediately"
    );

    // 8. Turning `mtls` back to `off` immediately restores unauthenticated TLS.
    let (st, _) = api_call(
        &app,
        Method::PATCH,
        "/v1/homestead/front-door",
        Some(&admin.token),
        Some(json!({"mtls": "off"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let res = https_with_optional_client_cert(tls_addr, "ellis.front.test", "/v1/homestead", None)
        .await
        .expect("mtls off should allow visitor again");
    assert!(res.starts_with("HTTP/1.1 200"), "{res}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn enrollment_permissions_browser_bundles_and_cloudflare_guard() {
    let store = Store::open_in_memory().unwrap();
    let admin = store.complete_setup("Ellis Homestead", "alex", "Alex").unwrap();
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
    let app = router_shared(hub.clone());

    // Remote enrollment via front door is permanently blocked.
    let (csr_pem, _) = make_csr();
    let (st, err) = api_call(
        &app,
        Method::POST,
        "/v1/sessions/current:issueClientCert",
        Some(&admin.token),
        Some(json!({"csr_pem": csr_pem})),
        true,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err}");

    // Guest cannot enroll even locally.
    let guest_rec = hub
        .store
        .create("people", None, json!({"display_name": "Pat", "role": "guest"}), "people/alex")
        .unwrap();
    let guest_tok = hub
        .store
        .start_session(&guest_rec.path(), Some("Guest Phone"))
        .unwrap();
    let (st, err) = api_call(
        &app,
        Method::POST,
        "/v1/sessions/current:issueClientCert",
        Some(&guest_tok.token),
        Some(json!({"format": "p12"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{err}");

    // Browser .p12 bundle is valid PKCS#12 protected by the returned passphrase.
    let (st, p12_resp) = api_call(
        &app,
        Method::POST,
        "/v1/sessions/current:issueClientCert",
        Some(&admin.token),
        Some(json!({"format": "p12", "label": "Work Laptop"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p12_resp}");
    assert_eq!(p12_resp["format"], "p12");
    assert_eq!(p12_resp["cert"]["kind"], "browser");
    let pass = p12_resp["passphrase"].as_str().unwrap();
    let p12_bytes = base64::engine::general_purpose::STANDARD
        .decode(p12_resp["bundle_base64"].as_str().unwrap())
        .unwrap();
    let ks = p12_keystore::KeyStore::from_pkcs12(
        &p12_bytes,
        pass,
        p12_keystore::Pkcs12ImportPolicy::Strict,
    )
    .expect("returned .p12 should decrypt with returned passphrase");
    assert_eq!(ks.entries().count(), 1);

    // Browser .mobileconfig profile wraps the PKCS#12 payload cleanly.
    let (st, mc_resp) = api_call(
        &app,
        Method::POST,
        "/v1/sessions/current:issueClientCert",
        Some(&admin.token),
        Some(json!({"format": "mobileconfig", "label": "Safari iPhone"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{mc_resp}");
    assert_eq!(mc_resp["format"], "mobileconfig");
    let xml = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(mc_resp["bundle_base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert!(xml.contains("com.apple.security.pkcs12"), "{xml}");
    assert!(xml.contains("Safari iPhone"), "{xml}");

    // Cloudflare front door rejects `mtls = required`.
    let cf = FrontDoorSettings {
        kind: "cloudflare".into(),
        relay: String::new(),
        name: "ellis".into(),
        domain: "example.com".into(),
        certificates: "acme".into(),
        fingerprint: String::new(),
        invite_code: String::new(),
        connect_uri: String::new(),
    };
    hub.store
        .put_setting("front_door", &serde_json::to_string(&cf).unwrap())
        .unwrap();
    let (st, err) = api_call(
        &app,
        Method::PATCH,
        "/v1/homestead/front-door",
        Some(&admin.token),
        Some(json!({"mtls": "required"})),
        false,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");

    // `revoke_all_access` revokes all client certs for that person.
    assert_eq!(hub.store.active_client_cert_count().unwrap(), 2);
    hub.store.revoke_all_access(&admin.principal).unwrap();
    assert_eq!(hub.store.active_client_cert_count().unwrap(), 0);
}

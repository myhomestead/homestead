//! The front door end to end: a relay, a hub that dials out to it, and a
//! visitor who reaches the hub over TLS through the relay.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use ed25519_dalek::{Signer, SigningKey};
use homestead_core::Store;
use homestead_relay::{read_line, signed_message, Config as RelayConfig, Relay};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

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

async fn plain(addr: std::net::SocketAddr, host: &str, path: &str) -> String {
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut out = String::new();
    let _ = tcp.read_to_string(&mut out).await;
    out
}

#[tokio::test]
async fn visitors_reach_the_hub_through_the_front_door() {
    let dir = std::env::temp_dir().join(format!("hs-fd-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    // The relay.
    let relay = Relay::new(RelayConfig {
        domain: "front.test".into(),
        registry: dir.join("names.json"),
        owner_key: None,
    })
    .unwrap();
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

    // A Homestead with the front door on.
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
                &json!({"relay": hubs_addr.to_string(), "name": "ellis", "domain": "front.test", "certificates": "self-signed"})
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
    let body: Value = serde_json::from_str(res.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body["display_name"], "Ellis Homestead");
    assert_eq!(body["front_door"]["status"]["state"], "connected");
    assert_eq!(body["front_door"]["origin"], "https://ellis.front.test");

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

    // No certificate for names that aren't this Homestead's.
    assert!(
        https(tls_addr, "chores.apps.ellis.front.test", "GET", "/", None)
            .await
            .is_err()
    );

    // Someone else can't take the name.
    let other = SigningKey::from_bytes(&[7u8; 32]);
    let tcp = TcpStream::connect(hubs_addr).await.unwrap();
    let (r, mut w) = tcp.into_split();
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

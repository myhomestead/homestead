//! The front door on a DigitalOcean server, against a fake DigitalOcean API
//! and a real relay standing in for the server.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::response::IntoResponse;
use homestead_core::Store;
use homestead_relay::{Config as RelayConfig, Relay};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
struct Fake {
    log: Vec<String>,
    user_data: String,
    records: Vec<Value>,
    droplet_alive: bool,
    polls: u32,
}

type Shared = Arc<Mutex<Fake>>;

async fn fake_do(State(fake): State<Shared>, req: Request) -> axum::response::Response {
    let method = req.method().to_string();
    let path = req.uri().path().trim_start_matches("/v2").to_string();
    let authed = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        == Some("Bearer do-token");
    let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let mut f = fake.lock().unwrap();
    f.log.push(format!("{method} {path}"));
    if !authed {
        return (
            axum::http::StatusCode::UNAUTHORIZED,
            axum::Json(json!({"id": "unauthorized", "message": "Unable to authenticate you"})),
        )
            .into_response();
    }
    let ok = |v: Value| axum::Json(v).into_response();
    match (method.as_str(), path.as_str()) {
        ("GET", "/account") => ok(json!({"account": {"status": "active"}})),
        ("GET", "/domains") => ok(json!({"domains": [{"name": "example.com"}]})),
        ("GET", "/domains/example.com") => ok(json!({"domain": {"name": "example.com"}})),
        ("POST", "/droplets") => {
            assert_eq!(body["size"], "s-1vcpu-512mb-10gb");
            f.user_data = body["user_data"].as_str().unwrap().to_string();
            f.droplet_alive = true;
            ok(json!({"droplet": {"id": 42, "status": "new"}}))
        }
        ("GET", "/droplets/42") => {
            f.polls += 1;
            if f.polls < 2 {
                ok(json!({"droplet": {"id": 42, "status": "new", "networks": {"v4": []}}}))
            } else {
                ok(
                    json!({"droplet": {"id": 42, "status": "active", "networks": {"v4": [
                    {"type": "private", "ip_address": "10.0.0.5"}, {"type": "public", "ip_address": "127.0.0.1"}]}}}),
                )
            }
        }
        ("POST", "/domains/example.com/records") => {
            let id = f.records.len() as u64 + 100;
            let mut r = body.clone();
            r["id"] = id.into();
            f.records.push(r.clone());
            (
                axum::http::StatusCode::CREATED,
                axum::Json(json!({"domain_record": r})),
            )
                .into_response()
        }
        ("DELETE", p) if p.starts_with("/domains/example.com/records/") => {
            let id: u64 = p.rsplit('/').next().unwrap().parse().unwrap();
            f.records.retain(|r| r["id"] != id);
            axum::http::StatusCode::NO_CONTENT.into_response()
        }
        ("DELETE", "/droplets/42") => {
            f.droplet_alive = false;
            axum::http::StatusCode::NO_CONTENT.into_response()
        }
        _ => (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"id": "not_found", "message": "nope"})),
        )
            .into_response(),
    }
}

async fn http(
    addr: SocketAddr,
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
    let json = out
        .split("\r\n\r\n")
        .nth(1)
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or(Value::Null);
    (out[9..12].parse().unwrap(), json)
}

#[tokio::test]
async fn the_hub_builds_its_own_front_door_on_digitalocean() {
    let dir = std::env::temp_dir().join(format!("hs-do-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();
    let fake: Shared = Arc::default();
    let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = api.local_addr().unwrap();
    let f2 = fake.clone();
    tokio::spawn(async move {
        axum::serve(api, axum::Router::new().fallback(fake_do).with_state(f2))
            .await
            .unwrap();
    });

    let db = dir.join("home.db").to_string_lossy().into_owned();
    let hub_port_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_port = hub_port_listener.local_addr().unwrap().port();
    let admin = {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store
            .put_setting("digitalocean_api_base", &format!("http://{api_addr}/v2"))
            .unwrap();
        store
            .put_setting("relay_download_url", "https://example.com/homestead-relay")
            .unwrap();
        store.put_setting("relay_sha256", &"ab".repeat(32)).unwrap();
        store
            .put_setting("relay_hub_port", &hub_port.to_string())
            .unwrap();
        store.put_setting("provision_poll_ms", "20").unwrap();
        store
            .put_setting(
                "acme_account_uri",
                "https://acme-v02.api.letsencrypt.org/acme/acct/123456",
            )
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
    let local = running.addr;

    // Preflight token check returns the domains in the DigitalOcean account.
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:checkToken",
        &admin,
        Some(json!({"provider": "digitalocean", "api_token": "bad"})),
    )
    .await;
    assert_eq!(status, 403, "{v}");
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:checkToken",
        &admin,
        Some(json!({"provider": "digitalocean", "api_token": "do-token"})),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["domains"], json!(["example.com"]));

    // The "server" comes up as a relay locked to this Homestead's key, which
    // the startup script carries. Read the key from there.
    let set_up = json!({"provider": "digitalocean", "api_token": "do-token", "domain": "example.com", "name": "ellis", "certificates": "self-signed"});
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:setUp",
        &admin,
        Some(set_up),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    let mut script = String::new();
    for _ in 0..200 {
        script = fake.lock().unwrap().user_data.clone();
        if !script.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let owner = script
        .split("--owner-key ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert!(script.contains(&format!(
        "echo '{}  /usr/local/bin/homestead-relay' | sha256sum -c -",
        "ab".repeat(32)
    )));
    assert!(script.contains("--domain example.com"));
    assert!(script.contains("passwd -l root"));
    assert!(script.contains("ufw default deny incoming"));
    assert!(script.contains("unattended-upgrades"));
    assert!(
        !script.contains("do-token"),
        "no secrets in the startup script"
    );

    let relay = Relay::new(RelayConfig {
        domain: "example.com".into(),
        registry: dir.join("names.json"),
        owner_key: Some(owner),
        invite_code: None,
        tls_cert: None,
        limits: homestead_relay::Limits::default(),
    })
    .unwrap();
    let expected_fp = relay.fingerprint().to_string();
    tokio::spawn(relay.clone().serve_hubs(hub_port_listener));

    let mut job = Value::Null;
    for _ in 0..300 {
        let (_, v) = http(local, "GET", "/v1/homestead/front-door", &admin, None).await;
        if v["job"]["state"] != "running" {
            job = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(job["job"]["state"], "done", "{job}");
    assert_eq!(job["job"]["restart_needed"], false, "{job}");
    assert_eq!(job["job"]["result"]["origin"], "https://ellis.example.com");
    assert_eq!(job["active_origin"], "https://ellis.example.com");
    assert_eq!(job["server"]["ip"], "127.0.0.1");
    let (_, hs) = http(local, "GET", "/v1/homestead", &admin, None).await;
    assert_eq!(hs["front_door"]["fingerprint"], expected_fp);
    assert_eq!(
        hs["front_door"]["caa_record"],
        "0 issue \"letsencrypt.org; accounturi=https://acme-v02.api.letsencrypt.org/acme/acct/123456; validationmethods=http-01\""
    );
    let recs = fake.lock().unwrap().records.clone();
    let a_names: Vec<&str> = recs
        .iter()
        .filter(|r| r["type"] == "A")
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(a_names, ["ellis", "*.ellis"]);
    let caa_issue = recs
        .iter()
        .find(|r| r["type"] == "CAA" && r["tag"] == "issue")
        .expect("CAA issue record");
    assert_eq!(caa_issue["name"], "ellis");
    assert_eq!(caa_issue["flags"], 0);
    assert_eq!(
        caa_issue["data"],
        "letsencrypt.org; accounturi=https://acme-v02.api.letsencrypt.org/acme/acct/123456; validationmethods=http-01"
    );
    let caa_wild = recs
        .iter()
        .find(|r| r["type"] == "CAA" && r["tag"] == "issuewild")
        .expect("CAA issuewild record");
    assert_eq!(caa_wild["name"], "ellis");
    assert_eq!(caa_wild["flags"], 0);
    assert_eq!(caa_wild["data"], ";");

    // DigitalOcean API token is stored in the 0o600 sidecar, not SQLite settings.
    {
        let store = Store::open(&db).unwrap();
        assert!(
            store
                .setting("digitalocean_api_token")
                .unwrap()
                .unwrap_or_default()
                .is_empty(),
            "digitalocean_api_token must not be stored in SQLite settings"
        );
    }

    // Live hot-swap: the running hub is ALREADY connected without restarting!
    assert_eq!(relay.connected(), ["ellis"]);
    let (status, tested) = http(
        local,
        "POST",
        "/v1/homestead/front-door:test",
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{tested}");
    assert_eq!(tested["ok"], true, "{tested}");

    // Removing it deletes the server, DNS records, and reverts live to localhost.
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:remove",
        &admin,
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["job"]["restart_needed"], false, "{v}");
    let (_, after) = http(local, "GET", "/v1/homestead/front-door", &admin, None).await;
    assert_eq!(after["active_origin"], running.local);
    let f = fake.lock().unwrap();
    assert!(!f.droplet_alive);
    assert!(f.records.is_empty());
    drop(f);
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_startup_script_refuses_odd_characters() {
    assert!(homestead_hub::digitalocean::user_data(
        "https://x/r",
        &"a".repeat(64),
        "example.com; rm -rf /",
        "k",
        7835
    )
    .is_err());
}

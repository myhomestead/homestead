//! The Cloudflare Tunnel front door, against a fake Cloudflare API and a
//! fake `cloudflared`.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Request, State};
use axum::response::IntoResponse;
use base64::Engine;
use homestead_core::Store;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
struct Fake {
    log: Vec<String>,
    records: Vec<Value>,
    next: u32,
}

type Shared = Arc<Mutex<Fake>>;

async fn fake_cloudflare(State(fake): State<Shared>, req: Request) -> axum::response::Response {
    let method = req.method().to_string();
    let uri = req.uri().to_string();
    let path = uri.trim_start_matches("/client/v4").to_string();
    let authed = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        == Some("Bearer cf-token");
    let bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let mut f = fake.lock().unwrap();
    f.log.push(format!("{method} {path}"));
    if !authed {
        return (
            axum::http::StatusCode::FORBIDDEN,
            axum::Json(json!({"success": false, "errors": [{"message": "Invalid API Token"}]})),
        )
            .into_response();
    }
    let ok = |result: Value| {
        axum::Json(json!({"success": true, "errors": [], "result": result})).into_response()
    };
    match (method.as_str(), path.as_str()) {
        ("GET", "/zones?name=example.com") | ("GET", "/zones?per_page=50") => {
            ok(json!([{"id": "z1", "name": "example.com", "account": {"id": "a1"}}]))
        }
        ("GET", p) if p.starts_with("/zones?") => ok(json!([])),
        ("POST", "/accounts/a1/cfd_tunnel") => {
            assert_eq!(body["config_src"], "cloudflare");
            ok(json!({"id": "t1", "token": "tunnel-token"}))
        }
        ("PUT", "/accounts/a1/cfd_tunnel/t1/configurations") => {
            let ingress = body["config"]["ingress"].as_array().expect("ingress array");
            assert!(ingress.len() >= 2, "expected explicit hostname rule + catch-all: {body}");
            assert!(ingress[0]["hostname"].as_str().is_some(), "expected hostname rule: {body}");
            assert!(ingress[0]["service"]
                .as_str()
                .unwrap()
                .starts_with("http://127.0.0.1:"));
            assert_eq!(
                ingress.last().unwrap()["service"],
                "http_status:404",
                "expected 404 catch-all at end of ingress: {body}"
            );
            ok(json!({}))
        }
        ("GET", p) if p.starts_with("/zones/z1/dns_records") => ok(Value::Array(f.records.clone())),
        ("POST", "/zones/z1/dns_records") => {
            f.next += 1;
            let mut r = body.clone();
            r["id"] = format!("r{}", f.next).into();
            f.records.push(r.clone());
            ok(r)
        }
        ("DELETE", p) if p.starts_with("/zones/z1/dns_records/") => {
            let id = p.rsplit('/').next().unwrap().to_string();
            f.records.retain(|r| r["id"] != id.as_str());
            ok(json!({"id": id}))
        }
        ("DELETE", "/accounts/a1/cfd_tunnel/t1") => ok(json!({})),
        _ => (
            axum::http::StatusCode::NOT_FOUND,
            axum::Json(json!({"success": false, "errors": [{"message": "no route"}]})),
        )
            .into_response(),
    }
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    host: &str,
    token: Option<&str>,
    body: Option<Value>,
    extra: &[(&str, &str)],
) -> (u16, Value) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n", body.len());
    if let Some(t) = token {
        head.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    s.write_all(format!("{head}\r\n{body}").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out[9..12].parse().unwrap();
    let json = out
        .split("\r\n\r\n")
        .nth(1)
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or(Value::Null);
    (status, json)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn the_hub_sets_up_runs_and_removes_a_cloudflare_tunnel() {
    let dir = std::env::temp_dir().join(format!("hs-cf-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).unwrap();

    let fake: Shared = Arc::default();
    let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = api.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            api,
            axum::Router::new()
                .fallback(fake_cloudflare)
                .with_state(fake),
        )
        .await
        .unwrap();
    });

    // A fake cloudflared that records its token and says it connected.
    let token_file = dir.join("token");
    let script = dir.join("cloudflared");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho \"$TUNNEL_TOKEN\" > {}\necho 'INF Registered tunnel connection connIndex=0' >&2\nsleep 30\n", token_file.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let db = dir.join("home.db").to_string_lossy().into_owned();
    let tunnel_port = free_port();
    let admin = {
        let store = Store::open(&db).unwrap();
        store
            .complete_setup("Ellis Homestead", "alex", "Alex")
            .unwrap();
        store
            .put_setting(
                "cloudflare_api_base",
                &format!("http://{api_addr}/client/v4"),
            )
            .unwrap();
        store
            .put_setting("cloudflared_path", &script.to_string_lossy())
            .unwrap();
        store
            .put_setting("cloudflare_port", &tunnel_port.to_string())
            .unwrap();
        store
            .start_session("people/alex", Some("test"))
            .unwrap()
            .token
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let first = homestead_apps::serve::start(&db, listener, "http://localhost:8787")
        .await
        .unwrap();
    let local = first.addr;

    let set_up = |token: &str| json!({"provider": "cloudflare", "api_token": token, "domain": "example.com", "name": "ellis"});
    let wait_job = || async {
        for _ in 0..100 {
            let (_, v) = http(
                local,
                "GET",
                "/v1/homestead/front-door",
                "localhost",
                Some(&admin),
                None,
                &[],
            )
            .await;
            if v["job"]["state"] != "running" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("setup never finished");
    };

    // Token preflight discovers the zones in the Cloudflare account.
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:checkToken",
        "localhost",
        Some(&admin),
        Some(json!({"provider": "cloudflare", "api_token": "cf-token"})),
        &[],
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["domains"], json!(["example.com"]));

    // A bad token fails with a useful message.
    let (status, _) = http(
        local,
        "POST",
        "/v1/homestead/front-door:setUp",
        "localhost",
        Some(&admin),
        Some(set_up("nope")),
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v = wait_job().await;
    assert_eq!(v["job"]["state"], "failed", "{v}");
    assert!(
        v["job"]["error"].as_str().unwrap().contains("Tunnel Edit"),
        "{v}"
    );

    let (status, _) = http(
        local,
        "POST",
        "/v1/homestead/front-door:setUp",
        "localhost",
        Some(&admin),
        Some(set_up("cf-token")),
        &[],
    )
    .await;
    assert_eq!(status, 200);
    let v = wait_job().await;
    assert_eq!(v["job"]["state"], "done", "{v}");
    assert_eq!(v["job"]["result"]["origin"], "https://ellis.example.com");
    assert_eq!(v["job"]["restart_needed"], false);
    assert_eq!(v["active_origin"], "https://ellis.example.com");

    // Live hot-swap: runs through Cloudflare immediately with no restart!
    let mut connected = Value::Null;
    for _ in 0..100 {
        let (_, v) = http(
            local,
            "GET",
            "/v1/homestead/front-door",
            "localhost",
            Some(&admin),
            None,
            &[],
        )
        .await;
        if v["status"]["state"] == "connected" {
            connected = v;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        connected["status"]["host"], "ellis.example.com",
        "{connected}"
    );
    assert_eq!(
        std::fs::read_to_string(&token_file).unwrap().trim(),
        "tunnel-token"
    );

    // What cloudflared delivers is never "this computer".
    let tunnel: SocketAddr = format!("127.0.0.1:{tunnel_port}").parse().unwrap();
    let cf = [("cf-connecting-ip", "127.0.0.1")];
    let (status, v) = http(
        tunnel,
        "GET",
        "/v1/homestead",
        "ellis.example.com",
        None,
        None,
        &cf,
    )
    .await;
    assert_eq!(status, 200, "{v}");
    // Unexpected Host headers on the tunnel port are rejected with 421 Misdirected Request.
    let (status, _) = http(
        tunnel,
        "GET",
        "/v1/homestead",
        "attacker.example.net",
        None,
        None,
        &cf,
    )
    .await;
    assert_eq!(status, 421, "unexpected Host must be refused on tunnel port");
    // Cloudflare tokens live in the 0o600 sidecar, not SQLite settings.
    {
        let store = Store::open(&db).unwrap();
        assert!(
            store
                .setting("cloudflare_api_token")
                .unwrap()
                .unwrap_or_default()
                .is_empty(),
            "cloudflare_api_token must not be stored in SQLite"
        );
        assert!(
            store
                .setting("cloudflare_tunnel_token")
                .unwrap()
                .unwrap_or_default()
                .is_empty(),
            "cloudflare_tunnel_token must not be stored in SQLite"
        );
    }
    let (status, v) = http(
        tunnel,
        "POST",
        "/v1/sessions:localSignIn",
        "ellis.example.com",
        None,
        Some(json!({"key": first.local_key})),
        &cf,
    )
    .await;
    assert_eq!(status, 403, "{v}");

    // Installing an app gives it a name at Cloudflare.
    let enc = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    let manifest = json!({"manifest_version": 1, "id": "chores", "display_name": "Chores", "version": "1.0.0", "pages": {"entry": "index.html"}, "permissions": ["tasks:read"]});
    let bundle = json!({"files": {"manifest.json": enc(&manifest.to_string()), "index.html": enc("<h1>Chores</h1>")}});
    let (status, v) = http(
        local,
        "POST",
        "/v1/apps:install",
        "localhost",
        Some(&admin),
        Some(bundle),
        &[],
    )
    .await;
    assert_eq!(status, 200, "{v}");

    let names = || async {
        let (_, v) = http(
            api_addr,
            "GET",
            "/client/v4/zones/z1/dns_records",
            "x",
            Some("cf-token"),
            None,
            &[],
        )
        .await;
        let mut n: Vec<String> = v["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_string())
            .collect();
        n.sort();
        n
    };
    let mut seen = vec![];
    for _ in 0..100 {
        seen = names().await;
        if seen.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(seen, ["chores--ellis.example.com", "ellis.example.com"]);

    // Removing it takes everything down.
    let (status, v) = http(
        local,
        "POST",
        "/v1/homestead/front-door:remove",
        "localhost",
        Some(&admin),
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(status, 200, "{v}");
    assert!(names().await.is_empty());
    let (_, v) = http(
        local,
        "GET",
        "/v1/homestead/front-door",
        "localhost",
        Some(&admin),
        None,
        &[],
    )
    .await;
    assert_eq!(v["kind"], Value::Null);

    std::fs::remove_dir_all(&dir).ok();
}

//! The front door through Cloudflare Tunnel: free, with no server to rent,
//! but TLS ends at Cloudflare's edge, so Cloudflare can see the traffic.
//! The console says so before anyone picks it.
//!
//! Setting up (in the background, with progress at
//! `GET /v1/homestead/front-door`):
//! 1. Find the domain's zone; it also names the Cloudflare account.
//! 2. Create a tunnel Cloudflare manages, sending every name to the hub's
//!    front-door port on this computer.
//! 3. Point `{name}.{domain}` at the tunnel, and `{app}--{name}.{domain}`
//!    for each installed app (flat names, so Cloudflare's free certificate
//!    covers them).
//!
//! While running, the hub keeps `cloudflared` going (it's found beside the
//! hub, on `PATH`, or at the `cloudflared_path` setting) and keeps app names
//! in step with installed apps. It keeps the API token to do that, so the
//! token should be limited to the zone's DNS and the account's tunnels.
//!
//! Requests from `cloudflared` arrive on their own port and are always
//! marked as coming through the front door, never from this computer.

use std::sync::Arc;
use std::time::Duration;

use homestead_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::Hub;

const DEFAULT_API: &str = "https://api.cloudflare.com/client/v4";
/// Where `cloudflared` delivers requests on this computer.
pub const DEFAULT_PORT: u16 = 8789;
const MAX_TUNNEL_VISITORS: usize = 256;
const HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct State {
    pub zone_id: String,
    pub account_id: String,
    pub tunnel_id: String,
    pub port: u16,
}

pub fn state(hub: &Hub) -> Result<Option<State>> {
    Ok(hub
        .store
        .setting("cloudflare")?
        .and_then(|s| serde_json::from_str(&s).ok()))
}

struct Api {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Api {
    fn new(hub: &Hub, token: &str) -> Result<Api> {
        let base = hub
            .store
            .setting("cloudflare_api_base")?
            .unwrap_or_else(|| DEFAULT_API.into());
        Ok(Api {
            base,
            token: token.to_string(),
            agent: ureq::AgentBuilder::new()
                .timeout(Duration::from_secs(30))
                .build(),
        })
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let req = self
            .agent
            .request(method, &format!("{}{path}", self.base))
            .set("authorization", &format!("Bearer {}", self.token));
        let res = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        let v: Value = match res {
            Ok(r) => r
                .into_json()
                .map_err(|e| Error::Internal(format!("Cloudflare: {e}")))?,
            Err(ureq::Error::Status(code, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                let msg = v["errors"][0]["message"]
                    .as_str()
                    .unwrap_or("request failed")
                    .to_string();
                return Err(match code {
                    401 | 403 => Error::PermissionDenied(format!(
                        "Cloudflare refused the token ({msg}). It needs Zone DNS Edit and Account Cloudflare Tunnel Edit."
                    )),
                    404 => Error::NotFound(format!("Cloudflare: {msg}")),
                    _ => Error::FailedPrecondition(format!("Cloudflare: {msg}")),
                });
            }
            Err(e) => {
                return Err(Error::FailedPrecondition(format!(
                    "couldn't reach Cloudflare: {e}"
                )))
            }
        };
        if v["success"] == false {
            let msg = v["errors"][0]["message"]
                .as_str()
                .unwrap_or("request failed");
            return Err(Error::FailedPrecondition(format!("Cloudflare: {msg}")));
        }
        Ok(v["result"].clone())
    }
}

/// Sets up the tunnel and names. `progress` gets each step as it starts.
pub fn set_up(
    hub: &Hub,
    token: &str,
    domain: &str,
    name: &str,
    progress: &dyn Fn(&str),
) -> Result<Value> {
    let api = Api::new(hub, token)?;
    progress(&format!("Finding {domain} in your Cloudflare account"));
    let zones = api.call("GET", &format!("/zones?name={domain}"), None)?;
    let zone = zones
        .as_array()
        .and_then(|z| z.first())
        .ok_or_else(|| Error::NotFound(format!("{domain} isn't in this Cloudflare account")))?;
    let zone_id = zone["id"].as_str().unwrap_or_default().to_string();
    let account_id = zone["account"]["id"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    progress("Creating a tunnel");
    let tunnel = api.call(
        "POST",
        &format!("/accounts/{account_id}/cfd_tunnel"),
        Some(json!({"name": format!("homestead-{name}"), "config_src": "cloudflare"})),
    )?;
    let tunnel_id = tunnel["id"].as_str().unwrap_or_default().to_string();
    let tunnel_token = match tunnel["token"].as_str() {
        Some(t) => t.to_string(),
        None => api
            .call(
                "GET",
                &format!("/accounts/{account_id}/cfd_tunnel/{tunnel_id}/token"),
                None,
            )?
            .as_str()
            .unwrap_or_default()
            .to_string(),
    };
    if tunnel_id.is_empty() || tunnel_token.is_empty() {
        return Err(Error::Internal(
            "Cloudflare didn't return the tunnel".into(),
        ));
    }
    let port = hub
        .store
        .setting("cloudflare_port")?
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let state = State {
        zone_id,
        account_id,
        tunnel_id,
        port,
    };
    let host = format!("{name}.{domain}");
    progress(&format!("Pointing {host} at the tunnel"));
    let names = sync_names_with(&api, hub, &state, &host)?;

    hub.store.put_setting(
        "cloudflare",
        &serde_json::to_string(&state).map_err(|e| Error::Internal(e.to_string()))?,
    )?;
    crate::frontdoor::save_secret(hub, "cloudflare_api_token", token)?;
    crate::frontdoor::save_secret(hub, "cloudflare_tunnel_token", &tunnel_token)?;
    Ok(json!({"origin": format!("https://{host}"), "names": names}))
}

/// The names that should point at the tunnel: the Homestead's, and one
/// per installed app with pages.
fn wanted_names(hub: &Hub, host: &str) -> Result<Vec<String>> {
    let mut names = vec![host.to_string()];
    for app in hub.store.apps()? {
        if app.version.is_some() {
            names.push(format!("{}--{host}", app.id));
        }
    }
    Ok(names)
}

fn sync_ingress(api: &Api, state: &State, wanted: &[String]) -> Result<()> {
    let service = format!("http://127.0.0.1:{}", state.port);
    let mut ingress: Vec<Value> = wanted
        .iter()
        .map(|h| json!({"hostname": h, "service": service}))
        .collect();
    ingress.push(json!({"service": "http_status:404"}));
    api.call(
        "PUT",
        &format!(
            "/accounts/{}/cfd_tunnel/{}/configurations",
            state.account_id, state.tunnel_id
        ),
        Some(json!({"config": {"ingress": ingress}})),
    )?;
    Ok(())
}

fn sync_names_with(api: &Api, hub: &Hub, state: &State, host: &str) -> Result<Vec<String>> {
    let target = format!("{}.cfargotunnel.com", state.tunnel_id);
    let existing = api.call(
        "GET",
        &format!(
            "/zones/{}/dns_records?type=CNAME&per_page=500",
            state.zone_id
        ),
        None,
    )?;
    let ours: Vec<(String, String)> = existing
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["content"] == target.as_str())
        .map(|r| {
            (
                r["name"].as_str().unwrap_or_default().to_string(),
                r["id"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    let wanted = wanted_names(hub, host)?;
    sync_ingress(api, state, &wanted)?;
    for name in &wanted {
        if !ours.iter().any(|(n, _)| n == name) {
            api.call(
                "POST",
                &format!("/zones/{}/dns_records", state.zone_id),
                Some(json!({"type": "CNAME", "name": name, "content": target, "proxied": true, "comment": "Homestead front door"})),
            )?;
        }
    }
    for (name, id) in &ours {
        if !wanted.contains(name) {
            api.call(
                "DELETE",
                &format!("/zones/{}/dns_records/{id}", state.zone_id),
                None,
            )?;
        }
    }
    Ok(wanted)
}

/// Brings Cloudflare's names in step with installed apps.
pub fn sync_names(hub: &Hub) -> Result<Vec<String>> {
    let (Some(state), Some(token), Some(fd)) = (
        state(hub)?,
        crate::frontdoor::load_secret(hub, "cloudflare_api_token")?,
        crate::frontdoor::Settings::load(hub)?,
    ) else {
        return Ok(vec![]);
    };
    let api = Api::new(hub, &token)?;
    sync_names_with(&api, hub, &state, &fd.host())
}

/// Removes the names and the tunnel, and forgets the token.
pub fn remove(hub: &Hub) -> Result<()> {
    if let (Some(state), Some(token)) = (
        state(hub)?,
        crate::frontdoor::load_secret(hub, "cloudflare_api_token")?,
    ) {
        let api = Api::new(hub, &token)?;
        let target = format!("{}.cfargotunnel.com", state.tunnel_id);
        let existing = api.call(
            "GET",
            &format!(
                "/zones/{}/dns_records?type=CNAME&per_page=500",
                state.zone_id
            ),
            None,
        )?;
        for r in existing.as_array().into_iter().flatten() {
            if r["content"] == target.as_str() {
                let id = r["id"].as_str().unwrap_or_default();
                api.call(
                    "DELETE",
                    &format!("/zones/{}/dns_records/{id}", state.zone_id),
                    None,
                )?;
            }
        }
        // Fails while cloudflared is still connected; the hub stops it first.
        api.call(
            "DELETE",
            &format!(
                "/accounts/{}/cfd_tunnel/{}",
                state.account_id, state.tunnel_id
            ),
            None,
        )?;
    }
    hub.store.put_setting("cloudflare", "")?;
    crate::frontdoor::delete_secret(hub, "cloudflare_api_token")?;
    crate::frontdoor::delete_secret(hub, "cloudflare_tunnel_token")?;
    Ok(())
}

/// Checks a Cloudflare API token and returns the active domain zones it can see.
pub fn check_token(hub: &Hub, token: &str) -> Result<Vec<String>> {
    let token = token.trim();
    if token.is_empty() {
        return Err(Error::invalid("api_token is required"));
    }
    let api = Api::new(hub, token)?;
    let zones = api.call("GET", "/zones?per_page=50", None)?;
    let mut domains: Vec<String> = zones
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|z| z["name"].as_str().map(str::to_string))
        .collect();
    domains.sort();
    domains.dedup();
    Ok(domains)
}

/// Starts the front-door port and `cloudflared`, and keeps app names in step.
pub fn start(hub: Arc<Hub>, router: axum::Router) {
    let Ok(Some(state)) = state(&hub) else { return };
    let run = hub.front_door.begin();
    hub.set_flat_app_hosts(true);
    hub.front_door
        .set(json!({"state": "connecting", "provider": "cloudflare"}));
    tokio::spawn(serve_port_with_stop(
        hub.clone(),
        router,
        state.port,
        run.clone(),
    ));
    tokio::spawn(run_cloudflared(Arc::downgrade(&hub), run.clone()));
    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        loop {
            let Some(hub) = weak.upgrade() else { break };
            if run.is_stopping() {
                break;
            }
            let notified = hub.front_door.names_changed.notified();
            let h = hub.clone();
            if let Ok(Err(e)) = tokio::task::spawn_blocking(move || sync_names(&h)).await {
                hub.front_door.note("names_error", &e.to_string());
            }
            tokio::select! {
                _ = run.stop.notified() => break,
                _ = tokio::time::timeout(Duration::from_secs(600), notified) => {}
            }
            if run.is_stopping() {
                break;
            }
        }
    });
}

fn allowed_tunnel_host(hub: &Hub, raw_host: &str) -> bool {
    let bare = match raw_host.split_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => h,
        Some(_) => return false,
        None => raw_host,
    }
    .trim_end_matches('.')
    .to_ascii_lowercase();
    let Ok(Some(fd)) = crate::frontdoor::Settings::load(hub) else {
        return false;
    };
    let base = fd.host().to_ascii_lowercase();
    if bare == base {
        return true;
    }
    let Some(prefix) = bare.strip_suffix(&format!("--{base}")) else {
        return false;
    };
    homestead_relay::valid_dns_label(prefix)
}

/// The port `cloudflared` delivers to. Everything here came through the
/// front door, whatever address it claims.
pub async fn serve_port(hub: Arc<Hub>, router: axum::Router, port: u16) {
    let run = crate::frontdoor::RunControl::default();
    serve_port_with_stop(hub, router, port, run).await;
}

async fn serve_port_with_stop(
    hub: Arc<Hub>,
    router: axum::Router,
    port: u16,
    run: crate::frontdoor::RunControl,
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            hub.front_door.set(json!({"state": "error", "provider": "cloudflare", "error": format!("port {port} is taken: {e}")}));
            return;
        }
    };
    let host_hub = hub.clone();
    let app = router.layer(axum::middleware::from_fn(
        move |mut req: axum::extract::Request, next: axum::middleware::Next| {
            let h = host_hub.clone();
            async move {
                let raw_host = req
                    .headers()
                    .get(axum::http::header::HOST)
                    .and_then(|v| v.to_str().ok())
                    .or_else(|| req.uri().authority().map(|a| a.as_str()))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !allowed_tunnel_host(&h, &raw_host) {
                    return axum::response::IntoResponse::into_response((
                        axum::http::StatusCode::MISDIRECTED_REQUEST,
                        "unexpected Host header for this Homestead",
                    ));
                }
                let client = req
                    .headers()
                    .get("cf-connecting-ip")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                req.extensions_mut()
                    .insert(crate::frontdoor::FrontDoorClient(client));
                next.run(req).await
            }
        },
    ));
    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_TUNNEL_VISITORS));
    loop {
        if run.is_stopping() {
            break;
        }
        let accepted = tokio::select! {
            _ = run.stop.notified() => break,
            res = listener.accept() => res,
        };
        let Ok((stream, _peer)) = accepted else {
            continue;
        };
        let Ok(permit) = sem.clone().try_acquire_owned() else {
            drop(stream);
            continue;
        };
        let svc_router = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let io = hyper_util::rt::TokioIo::new(stream);
            let service = hyper::service::service_fn(
                move |req: hyper::Request<hyper::body::Incoming>| {
                    let mut r = svc_router.clone();
                    async move {
                        let req = req.map(axum::body::Body::new);
                        tower::ServiceExt::oneshot(&mut r, req).await
                    }
                },
            );
            let mut builder =
                hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
            builder
                .http1()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HTTP_HEADER_TIMEOUT);
            let _ = builder.serve_connection(io, service).await;
        });
    }
}

/// Where `cloudflared` is: the `cloudflared_path` setting, beside the hub
/// (where the desktop app bundles it), or on `PATH`.
fn cloudflared_path(hub: &Hub) -> Option<std::path::PathBuf> {
    if let Ok(Some(p)) = hub.store.setting("cloudflared_path") {
        if !p.is_empty() {
            return Some(p.into());
        }
    }
    let exe = if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    };
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
    {
        let beside = dir.join(exe);
        if beside.is_file() {
            return Some(beside);
        }
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

/// Returns true if a `cloudflared` executable is available on this computer.
pub fn cloudflared_found(hub: &Hub) -> bool {
    cloudflared_path(hub).is_some()
}

/// Keeps `cloudflared` running, restarting it with backoff.
async fn run_cloudflared(weak: std::sync::Weak<Hub>, run: crate::frontdoor::RunControl) {
    use tokio::io::AsyncBufReadExt;
    let mut wait = Duration::from_secs(1);
    loop {
        let Some(hub) = weak.upgrade() else { return };
        if run.is_stopping() {
            return;
        }
        let token = crate::frontdoor::load_secret(&hub, "cloudflare_tunnel_token")
            .ok()
            .flatten()
            .unwrap_or_default();
        let Some(path) = cloudflared_path(&hub) else {
            hub.front_door.set(json!({"state": "error", "provider": "cloudflare",
                "error": "cloudflared isn't installed. The desktop app includes it; otherwise install it from Cloudflare."}));
            drop(hub);
            tokio::select! {
                _ = run.stop.notified() => return,
                _ = tokio::time::sleep(Duration::from_secs(60)) => continue,
            }
        };
        // The token goes in the environment, not the command line, so other
        // programs on this computer can't read it from the process list.
        let child = tokio::process::Command::new(&path)
            .args(["tunnel", "--no-autoupdate", "run"])
            .env("TUNNEL_TOKEN", &token)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                hub.front_door.set(json!({"state": "error", "provider": "cloudflare", "error": format!("couldn't start cloudflared: {e}")}));
                drop(hub);
                tokio::select! {
                    _ = run.stop.notified() => return,
                    _ = tokio::time::sleep(wait) => {}
                }
                wait = (wait * 2).min(Duration::from_secs(60));
                continue;
            }
        };
        hub.front_door
            .set(json!({"state": "connecting", "provider": "cloudflare"}));
        drop(hub);
        let mut lines = tokio::io::BufReader::new(child.stderr.take().expect("stderr")).lines();
        let mut last = String::new();
        loop {
            tokio::select! {
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        if l.contains("Registered tunnel connection") {
                            if let Some(hub) = weak.upgrade() {
                                let host = crate::frontdoor::Settings::load(&hub).ok().flatten().map(|s| s.host());
                                hub.front_door.set(json!({"state": "connected", "provider": "cloudflare", "host": host}));
                            }
                            wait = Duration::from_secs(1);
                        } else if l.contains("ERR") {
                            last = l;
                        }
                    }
                    _ => break,
                },
                _ = run.stop.notified() => {
                    let _ = child.kill().await;
                    return;
                }
            }
        }
        let _ = child.wait().await;
        if run.is_stopping() {
            return;
        }
        if let Some(hub) = weak.upgrade() {
            let error = if last.is_empty() {
                "cloudflared stopped".to_string()
            } else {
                last
            };
            hub.front_door
                .set(json!({"state": "error", "provider": "cloudflare", "error": error}));
        }
        tokio::select! {
            _ = run.stop.notified() => return,
            _ = tokio::time::sleep(wait) => {}
        }
        wait = (wait * 2).min(Duration::from_secs(60));
    }
}

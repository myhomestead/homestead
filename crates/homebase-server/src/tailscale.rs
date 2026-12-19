//! One-click Tailscale detection and HTTPS serving (no relay, no domain purchase).
//!
//! Uses the local `tailscale` CLI when installed:
//! - `GET /v1/homestead/tailscale` probes `tailscale status --json`.
//! - `POST /v1/homestead/tailscale:enable` runs `tailscale serve --bg http://127.0.0.1:<port>`
//!   and activates `remote_access = "tailscale"` live.
//! - `POST /v1/homestead/tailscale:disable` turns `tailscale serve` off and returns to `local`.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use hyper_util::rt::TokioTimer;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};
use homestead_core::Error;

/// Default dedicated loopback port for `tailscale serve`, keeping Tailscale
/// traffic strictly separate from the hub's local loopback listener.
pub const DEFAULT_PORT: u16 = 8790;
const MAX_TAILSCALE_VISITORS: usize = 256;
const HTTP_HEADER_TIMEOUT: Duration = Duration::from_secs(15);

/// Request extension marking a request that arrived via the dedicated
/// Tailscale reverse-proxy listener (never `x-homestead-peer: loopback`).
#[derive(Clone, Debug)]
pub struct TailscaleClient(pub String);

/// Configured loopback proxy port for `tailscale serve`.
pub fn proxy_port(hub: &Hub) -> u16 {
    hub.store
        .setting("tailscale_port")
        .ok()
        .flatten()
        .and_then(|p| p.parse().ok())
        .unwrap_or(DEFAULT_PORT)
}

/// Validates that a request arriving on the Tailscale proxy port carries a
/// `Host` matching the configured `tailscale_origin` (or its app origins).
pub fn allowed_tailscale_host(hub: &Hub, raw_host: &str) -> bool {
    let Some(bare) = crate::hosts::strip_port(raw_host) else {
        return false;
    };
    let Ok(Some(origin)) = hub.store.setting("tailscale_origin") else {
        return false;
    };
    let Some(base) = crate::hosts::host_from_origin(&origin) else {
        return false;
    };
    crate::hosts::matches_origin_host(&bare, &base)
}

/// Extracts a stable per-peer rate-limit key from Tailscale reverse-proxy
/// headers (falling back to `"tailscale"`, never `"127.0.0.1"` / `"local"`).
fn peer_identity_from_headers(headers: &axum::http::HeaderMap) -> String {
    if let Some(login) = headers
        .get("tailscale-user-login")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.bytes().any(|b| b <= 0x20 || b == 0x7f))
    {
        return format!("ts:{login}");
    }
    if let Some(xff) = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return xff.to_string();
    }
    "tailscale".to_string()
}

/// Starts the dedicated loopback listener that `tailscale serve` proxies into.
pub fn start(hub: Arc<Hub>, router: axum::Router) {
    let run = hub.front_door.begin();
    let port = proxy_port(&hub);
    hub.front_door.set(json!({
        "state": "connected",
        "provider": "tailscale",
        "port": port,
    }));
    tokio::spawn(serve_port_with_stop(hub, router, port, run));
}

/// Serves Tailscale reverse-proxy traffic on a dedicated loopback port with
/// bounded concurrency, HTTP header read timeouts, strict `Host` validation,
/// and `TailscaleClient` provenance tagging.
pub(crate) async fn serve_port_with_stop(
    hub: Arc<Hub>,
    router: axum::Router,
    port: u16,
    run: crate::frontdoor::RunControl,
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            hub.front_door.set(json!({
                "state": "error",
                "provider": "tailscale",
                "error": format!("Tailscale proxy port {port} is taken: {e}"),
            }));
            return;
        }
    };
    serve_listener_with_stop(hub, router, listener, run).await;
}

/// Like [`serve_port_with_stop`], using an already-bound listener (for tests).
pub(crate) async fn serve_listener_with_stop(
    hub: Arc<Hub>,
    router: axum::Router,
    listener: tokio::net::TcpListener,
    run: crate::frontdoor::RunControl,
) {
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
                if !allowed_tailscale_host(&h, &raw_host) {
                    return axum::response::IntoResponse::into_response((
                        axum::http::StatusCode::MISDIRECTED_REQUEST,
                        "unexpected Host header for this Tailscale Homestead",
                    ));
                }
                let client = peer_identity_from_headers(req.headers());
                req.extensions_mut().insert(TailscaleClient(client));
                next.run(req).await
            }
        },
    ));
    let sem = Arc::new(Semaphore::new(MAX_TAILSCALE_VISITORS));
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
            let service = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                let mut r = svc_router.clone();
                async move {
                    let req = req.map(axum::body::Body::new);
                    tower::ServiceExt::oneshot(&mut r, req).await
                }
            });
            let mut builder =
                hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(HTTP_HEADER_TIMEOUT);
            let _ = builder.serve_connection(io, service).await;
        });
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Status {
    pub installed: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Parses `tailscale status --json` output into a friendly [`Status`].
pub fn parse_status_json(raw: &str, active: bool) -> Status {
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return Status {
            installed: true,
            running: false,
            dns_name: None,
            origin: None,
            active,
            detail: Some("Could not read Tailscale status.".into()),
        };
    };
    let backend = v
        .get("BackendState")
        .and_then(Value::as_str)
        .unwrap_or("");
    let running = backend == "Running";
    let dns_name = v
        .get("Self")
        .and_then(|s| s.get("DNSName"))
        .and_then(Value::as_str)
        .map(|s| s.trim_end_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let origin = dns_name.as_ref().map(|d| format!("https://{d}"));
    let detail = if !running {
        Some(match backend {
            "NeedsLogin" => "Tailscale is installed, but not signed in yet.".into(),
            "Stopped" => "Tailscale is installed, but currently turned off.".into(),
            "" => "Tailscale isn't running yet.".into(),
            other => format!("Tailscale state: {other}."),
        })
    } else if dns_name.is_none() {
        Some("Enable MagicDNS and HTTPS in your Tailscale admin console to get a Tailscale address.".into())
    } else {
        None
    };
    Status {
        installed: true,
        running,
        dns_name,
        origin,
        active,
        detail,
    }
}

async fn run_tailscale(args: &[&str]) -> Result<std::process::Output, String> {
    let fut = Command::new("tailscale").args(args).output();
    match tokio::time::timeout(Duration::from_secs(5), fut).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err("not_installed".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("Tailscale took too long to answer.".into()),
    }
}

pub async fn probe(active: bool) -> Status {
    match run_tailscale(&["status", "--json"]).await {
        Ok(out) if out.status.success() => {
            parse_status_json(&String::from_utf8_lossy(&out.stdout), active)
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Status {
                installed: true,
                running: false,
                dns_name: None,
                origin: None,
                active,
                detail: Some(if err.is_empty() {
                    "Tailscale isn't running.".into()
                } else {
                    err
                }),
            }
        }
        Err(e) if e == "not_installed" => Status {
            installed: false,
            running: false,
            dns_name: None,
            origin: None,
            active,
            detail: Some("Tailscale isn't installed on this computer.".into()),
        },
        Err(e) => Status {
            installed: true,
            running: false,
            dns_name: None,
            origin: None,
            active,
            detail: Some(e),
        },
    }
}

/// `GET /v1/homestead/tailscale` (admins): detects Tailscale on this computer.
pub async fn get(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let active = hub
        .store
        .setting("remote_access")?
        .is_some_and(|v| v == "tailscale");
    let mut st = probe(active).await;
    if st.origin.is_none() {
        if let Some(saved) = hub.store.setting("tailscale_origin")? {
            if !saved.is_empty() {
                st.origin = Some(saved);
            }
        }
    }
    ok_json(st)
}

/// `POST /v1/homestead/tailscale:enable` (admins): configures `tailscale serve`
/// for this Homestead and switches `remote_access` to `"tailscale"` live.
pub async fn enable(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let st = probe(false).await;
    if !st.installed {
        return Err(ApiError(Error::FailedPrecondition(
            "Install Tailscale on this computer first, then try again.".into(),
        )));
    }
    if !st.running {
        return Err(ApiError(Error::FailedPrecondition(
            st.detail
                .unwrap_or_else(|| "Sign in to Tailscale on this computer first.".into()),
        )));
    }
    let Some(origin) = st.origin.clone() else {
        return Err(ApiError(Error::FailedPrecondition(
            "Enable MagicDNS and HTTPS certificates in your Tailscale admin console first.".into(),
        )));
    };
    let port = proxy_port(&hub);
    let target = format!("http://127.0.0.1:{port}");
    let out = run_tailscale(&["serve", "--bg", &target])
        .await
        .map_err(|e| ApiError(Error::FailedPrecondition(format!("Tailscale serve failed: {e}"))))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(ApiError(Error::FailedPrecondition(format!(
            "Could not turn on Tailscale HTTPS: {msg}"
        ))));
    }
    hub.store.put_setting("tailscale_origin", &origin)?;
    hub.store.put_setting("remote_access", "tailscale")?;
    hub.store
        .log_auth(&who.path(), "tailscale.enable", &origin)?;
    if hub.has_front_door_runtime() {
        hub.apply_front_door()
            .map_err(|e| ApiError(Error::Internal(e)))?;
    } else {
        hub.set_origin(&origin)
            .map_err(|e| ApiError(Error::Internal(e)))?;
    }
    ok_json(json!({
        "origin": origin,
        "remote_access": "tailscale",
        "restart_needed": false,
    }))
}

/// `POST /v1/homestead/tailscale:disable` (admins): turns off `tailscale serve`
/// and returns to local network mode live.
pub async fn disable(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let _ = run_tailscale(&["serve", "--https=443", "off"]).await;
    hub.store.put_setting("tailscale_origin", "")?;
    hub.store.put_setting("remote_access", "local")?;
    hub.store
        .log_auth(&who.path(), "tailscale.disable", "local")?;
    if hub.has_front_door_runtime() {
        hub.apply_front_door()
            .map_err(|e| ApiError(Error::Internal(e)))?;
    }
    ok_json(json!({
        "remote_access": "local",
        "restart_needed": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_tailscale_status() {
        let raw = r#"{
            "BackendState": "Running",
            "Self": { "DNSName": "ellis-mac.tail1234.ts.net." }
        }"#;
        let st = parse_status_json(raw, true);
        assert!(st.installed);
        assert!(st.running);
        assert!(st.active);
        assert_eq!(st.dns_name.as_deref(), Some("ellis-mac.tail1234.ts.net"));
        assert_eq!(st.origin.as_deref(), Some("https://ellis-mac.tail1234.ts.net"));
        assert!(st.detail.is_none());
    }

    #[test]
    fn parses_needs_login_tailscale_status() {
        let raw = r#"{"BackendState": "NeedsLogin", "Self": {"DNSName": ""}}"#;
        let st = parse_status_json(raw, false);
        assert!(st.installed);
        assert!(!st.running);
        assert!(st.origin.is_none());
        assert!(st.detail.as_deref().unwrap_or("").contains("not signed in"));
    }
}

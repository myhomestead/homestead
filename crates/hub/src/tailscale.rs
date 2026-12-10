//! One-click Tailscale detection and HTTPS serving (no relay, no domain purchase).
//!
//! Uses the local `tailscale` CLI when installed:
//! - `GET /v1/homestead/tailscale` probes `tailscale status --json`.
//! - `POST /v1/homestead/tailscale:enable` runs `tailscale serve --bg http://127.0.0.1:<port>`
//!   and activates `remote_access = "tailscale"` live.
//! - `POST /v1/homestead/tailscale:disable` turns `tailscale serve` off and returns to `local`.

use std::time::Duration;

use axum::extract::State;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::process::Command;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState};
use homestead_core::Error;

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

fn tailscale_bin() -> std::path::PathBuf {
    let candidates = [
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        "/opt/homebrew/bin/tailscale",
        "/usr/local/bin/tailscale",
    ];
    if let Some(found) = std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .map(|d| d.join(if cfg!(windows) { "tailscale.exe" } else { "tailscale" }))
        .find(|p| p.is_file())
    {
        return found;
    }
    for c in candidates {
        let p = std::path::PathBuf::from(c);
        if p.is_file() {
            return p;
        }
    }
    std::path::PathBuf::from("tailscale")
}

async fn run_tailscale(args: &[&str], timeout_secs: u64) -> Result<std::process::Output, String> {
    let fut = Command::new(tailscale_bin()).args(args).output();
    match tokio::time::timeout(Duration::from_secs(timeout_secs), fut).await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Err("not_installed".into()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("Tailscale took too long to answer.".into()),
    }
}

pub async fn probe(active: bool) -> Status {
    match run_tailscale(&["status", "--json"], 5).await {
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
    let port = hub.local_port().unwrap_or(8787);
    let target = format!("http://127.0.0.1:{port}");
    let out = run_tailscale(&["serve", "--bg", &target], 30)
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
    let _ = run_tailscale(&["serve", "--https=443", "off"], 15).await;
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

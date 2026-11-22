//! Setting up the front door from the console.
//!
//! | What | Route |
//! | --- | --- |
//! | How it's set up, and any setup running | `GET /v1/homestead/front-door` |
//! | Set one up | `POST /v1/homestead/front-door:setUp` |
//! | Take it down | `POST /v1/homestead/front-door:remove` |
//!
//! All admins only. Setup runs in the background; the GET shows each step.
//! It takes effect when the hub next starts, since the Homestead's address
//! changes.

use std::sync::Arc;

use axum::extract::State;
use homestead_core::Error;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::frontdoor::Settings;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

pub async fn get(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let settings = Settings::load(&hub)?;
    ok_json(json!({
        "path": "homestead/front-door",
        "kind": settings.as_ref().map(|s| s.kind.clone()),
        "origin": settings.as_ref().map(Settings::origin),
        "active_origin": hub.origin(),
        "status": hub.front_door.status(),
        "job": hub.front_door.job.lock().expect("front door lock").clone(),
        "provider": hub.store.setting("front_door_provider")?,
        "server": crate::digitalocean::summary(&hub)?,
    }))
}

fn field<'a>(body: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{key} is required"))))
}

pub async fn set_up(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let provider = field(&body, "provider")?.to_string();
    let name = field(&body, "name")?.to_lowercase();
    let domain = field(&body, "domain")?.trim_end_matches('.').to_lowercase();
    if !homestead_relay::valid_name(&name) {
        return Err(ApiError(Error::invalid(
            "the name must be 3-30 lowercase letters, digits and single hyphens",
        )));
    }
    if !domain.contains('.') || domain.contains(['/', ':', ' ']) {
        return Err(ApiError(Error::invalid(
            "the domain looks like example.com",
        )));
    }
    if !matches!(provider.as_str(), "cloudflare" | "digitalocean") {
        return Err(ApiError(Error::invalid(
            "provider is cloudflare or digitalocean",
        )));
    }
    if Settings::load(&hub)?.is_some() {
        return Err(ApiError(Error::FailedPrecondition(
            "remove the current front door first".into(),
        )));
    }
    {
        let mut job = hub.front_door.job.lock().expect("front door lock");
        if job["state"] == "running" {
            return Err(ApiError(Error::FailedPrecondition(
                "a setup is already running".into(),
            )));
        }
        *job = json!({"action": "set_up", "provider": provider, "state": "running", "steps": []});
    }
    hub.store.log_auth(
        &who.path(),
        "front_door.set_up",
        &format!("{provider}:{name}.{domain}"),
    )?;
    let h: Arc<Hub> = hub.clone();
    tokio::task::spawn_blocking(move || {
        let progress = |step: &str| {
            let mut job = h.front_door.job.lock().expect("front door lock");
            if let Some(steps) = job["steps"].as_array_mut() {
                steps.push(step.into());
            }
        };
        let result = match provider.as_str() {
            "cloudflare" => {
                let token = body["api_token"].as_str().unwrap_or("").trim().to_string();
                crate::cloudflare::set_up(&h, &token, &domain, &name, &progress).and_then(|out| {
                    let s = Settings {
                        kind: "cloudflare".into(),
                        relay: String::new(),
                        name: name.clone(),
                        domain: domain.clone(),
                        certificates: "cloudflare".into(),
                        fingerprint: String::new(),
                    };
                    save(&h, &s, "cloudflare")?;
                    Ok(out)
                })
            }
            _ => crate::digitalocean::set_up(&h, &body, &domain, &name, &progress),
        };
        let mut job = h.front_door.job.lock().expect("front door lock");
        match result {
            Ok(out) => {
                job["state"] = "done".into();
                job["result"] = out;
                job["restart_needed"] = true.into();
            }
            Err(e) => {
                job["state"] = "failed".into();
                job["error"] = e.to_string().into();
            }
        }
    });
    get_json(&hub)
}

/// Saves the front door's settings and turns it on for the next start.
pub(crate) fn save(hub: &Hub, s: &Settings, provider: &str) -> homestead_core::Result<()> {
    hub.store.put_setting(
        "front_door",
        &serde_json::to_string(s).map_err(|e| Error::Internal(e.to_string()))?,
    )?;
    hub.store.put_setting("front_door_provider", provider)?;
    hub.store.put_setting("remote_access", "relay")
}

fn get_json(hub: &Hub) -> ApiResult {
    ok_json(json!({
        "path": "homestead/front-door",
        "job": hub.front_door.job.lock().expect("front door lock").clone(),
    }))
}

pub async fn remove(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let provider = hub
        .store
        .setting("front_door_provider")?
        .unwrap_or_default();
    hub.front_door.stop();
    hub.store
        .log_auth(&who.path(), "front_door.remove", &provider)?;
    let h = hub.clone();
    let result = tokio::task::spawn_blocking(move || -> homestead_core::Result<()> {
        // Give cloudflared a moment to disconnect before deleting its tunnel.
        std::thread::sleep(std::time::Duration::from_millis(500));
        // Clean up whatever exists, even from a setup that failed halfway.
        let _ = &provider;
        crate::cloudflare::remove(&h)?;
        crate::digitalocean::remove(&h, body["api_token"].as_str().unwrap_or(""))?;
        h.store.put_setting("front_door", "")?;
        h.store.put_setting("front_door_provider", "")?;
        h.store.put_setting("remote_access", "local")
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    result?;
    *hub.front_door.job.lock().expect("front door lock") =
        json!({"action": "remove", "state": "done", "restart_needed": true});
    get_json(&hub)
}

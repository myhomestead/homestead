//! Setting up the front door from the console.
//!
//! | What | Route |
//! | --- | --- |
//! | How it's set up, and any setup running | `GET /v1/homestead/front-door` |
//! | Check a cloud token and list its domains | `POST /v1/homestead/front-door:checkToken` |
//! | Set one up (DigitalOcean, Cloudflare, or shared relay) | `POST /v1/homestead/front-door:setUp` |
//! | Test live reachability | `POST /v1/homestead/front-door:test` |
//! | Take it down | `POST /v1/homestead/front-door:remove` |
//!
//! All admins only. Setup and removal take effect immediately without
//! restarting the hub.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use homestead_core::Error;
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::frontdoor::Settings;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

pub async fn get(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let settings = Settings::load(&hub)?;
    let policy = crate::frontdoor_policy::PolicyMode::load(&hub);
    let mtls = crate::frontdoor_mtls::MtlsMode::load(&hub);
    let active_client_certs = hub.store.active_client_cert_count()?;
    let mtls_supported = settings.as_ref().is_some_and(|s| s.kind == "relay");
    ok_json(json!({
        "path": "homestead/front-door",
        "kind": settings.as_ref().map(|s| s.kind.clone()),
        "origin": settings.as_ref().map(Settings::origin),
        "active_origin": hub.origin(),
        "status": hub.front_door.status(),
        "policy": policy.as_str(),
        "mtls": mtls.as_str(),
        "mtls_supported": mtls_supported,
        "active_client_certs": active_client_certs,
        "remote_admin_until": hub.front_door_policy.remote_admin_until(),
        "caa_record": crate::frontdoor::caa_record_for(&hub),
        "job": hub.front_door.job.lock().expect("front door lock").clone(),
        "provider": hub.store.setting("front_door_provider")?,
        "server": crate::digitalocean::summary(&hub)?,
    }))
}

/// `PATCH /v1/homestead/front-door`: updates front-door security policy
/// (`apps_and_shares`, `shares_only`, or `full_remote`) and optional mTLS
/// enforcement (`off` or `required`). Home-network only.
pub async fn update_policy(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(
            "front-door security policy can only be changed on your home network".into(),
        )));
    }
    let body = crate::parse_json(&body)?;
    if let Some(raw) = body.get("policy").and_then(Value::as_str) {
        let mode = crate::frontdoor_policy::PolicyMode::parse(raw)?;
        hub.store
            .put_setting(crate::frontdoor_policy::SETTING_POLICY, mode.as_str())?;
        // Switching policy clears any active timed unlock.
        hub.front_door_policy.set_remote_admin_unlock(0);
        hub.store.log_auth(
            &who.path(),
            "front_door.policy",
            &format!("homestead/front-door:{}", mode.as_str()),
        )?;
    }
    if let Some(raw_mtls) = body.get("mtls").and_then(Value::as_str) {
        let mode = crate::frontdoor_mtls::MtlsMode::parse(raw_mtls)?;
        if mode == crate::frontdoor_mtls::MtlsMode::Required {
            if let Some(settings) = Settings::load(&hub)? {
                if settings.kind != "relay" {
                    return Err(ApiError(Error::invalid(
                        "mTLS requires the relay front door; Cloudflare Tunnel terminates TLS at Cloudflare's edge",
                    )));
                }
            }
            if hub.store.active_client_cert_count()? == 0 {
                return Err(ApiError(Error::invalid(
                    "enroll at least one device or browser certificate on your home network before requiring mTLS",
                )));
            }
        }
        hub.store
            .put_setting(crate::frontdoor_mtls::SETTING_MTLS, mode.as_str())?;
        hub.store.log_auth(
            &who.path(),
            "front_door.mtls",
            &format!("homestead/front-door:mtls:{}", mode.as_str()),
        )?;
    }
    get(State(hub), Auth(who)).await
}

/// `POST /v1/homestead/front-door:unlockRemoteAdmin`: temporarily allows remote
/// admin actions for `minutes` (1..=60, default 15; 0 locks immediately).
/// Home-network only.
pub async fn unlock_remote_admin(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(
            "remote admin unlock can only be triggered on your home network".into(),
        )));
    }
    let body = crate::parse_json(&body)?;
    let minutes = match body.get("minutes") {
        None | Some(Value::Null) => 15u64,
        Some(v) => v
            .as_u64()
            .ok_or_else(|| ApiError(Error::invalid("minutes must be an integer between 0 and 60")))?,
    };
    let until = hub.front_door_policy.set_remote_admin_unlock(minutes);
    hub.store.log_auth(
        &who.path(),
        if until.is_some() {
            "front_door.unlock_remote_admin"
        } else {
            "front_door.lock_remote_admin"
        },
        "homestead/front-door",
    )?;
    ok_json(json!({
        "policy": crate::frontdoor_policy::PolicyMode::load(&hub).as_str(),
        "remote_admin_until": until,
    }))
}

fn field<'a>(body: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid(format!("{key} is required"))))
}

/// `POST /v1/homestead/front-door:checkToken`: validates a DigitalOcean or
/// Cloudflare API token up front and returns the domains in that account so
/// the wizard can offer a dropdown.
pub async fn check_token(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let provider = field(&body, "provider")?.to_string();
    let token = field(&body, "api_token")?.to_string();
    if !matches!(provider.as_str(), "digitalocean" | "cloudflare") {
        return Err(ApiError(Error::invalid(
            "provider is digitalocean or cloudflare",
        )));
    }
    let h = hub.clone();
    let p = provider.clone();
    let domains = tokio::task::spawn_blocking(move || match p.as_str() {
        "cloudflare" => crate::cloudflare::check_token(&h, &token),
        _ => crate::digitalocean::check_token(&h, &token),
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    ok_json(json!({
        "ok": true,
        "provider": provider,
        "domains": domains,
    }))
}

/// `POST /v1/homestead/front-door:test`: checks that the active front door is
/// connected and (when using real HTTPS) reachable at its public address.
pub async fn test_connection(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let Some(settings) = Settings::load(&hub)? else {
        return Err(ApiError(Error::FailedPrecondition(
            "no front door is set up".into(),
        )));
    };
    let origin = settings.origin();
    let status = hub.front_door.status();
    let state = status["state"].as_str().unwrap_or("off").to_string();
    if state != "connected" {
        let detail = status["error"]
            .as_str()
            .unwrap_or("not connected yet; wait a moment and try again")
            .to_string();
        return ok_json(json!({
            "ok": false,
            "origin": origin,
            "state": state,
            "detail": detail,
        }));
    }
    if settings.certificates == "self-signed" {
        return ok_json(json!({
            "ok": true,
            "origin": origin,
            "state": state,
            "detail": "Connected to the front door (self-signed development certificate).",
        }));
    }
    let url = format!("{origin}/v1/homestead");
    let probe = tokio::task::spawn_blocking(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(6))
            .build();
        match agent.get(&url).call() {
            Ok(r) if r.status() == 200 => Ok(()),
            Ok(r) => Err(format!("answered with HTTP {}", r.status())),
            Err(e) => Err(e.to_string()),
        }
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    match probe {
        Ok(()) => ok_json(json!({
            "ok": true,
            "origin": origin,
            "state": state,
            "detail": "Verified: your Homestead answers over HTTPS from the Internet.",
        })),
        Err(why) => ok_json(json!({
            "ok": false,
            "origin": origin,
            "state": state,
            "detail": format!("Connected to the front door, but the public HTTPS check didn't pass yet ({why}). DNS or the first certificate can take a minute."),
        })),
    }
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
    if !homestead_relay::valid_name(&name) {
        return Err(ApiError(Error::invalid(
            "the name must be 3-30 lowercase letters, digits and single hyphens",
        )));
    }
    if !matches!(provider.as_str(), "cloudflare" | "digitalocean" | "shared") {
        return Err(ApiError(Error::invalid(
            "provider is digitalocean, cloudflare, or shared",
        )));
    }
    let domain = if provider == "shared" {
        let uri_raw = field(&body, "connect_uri")?;
        let parsed = homestead_relay::parse_relay_uri(uri_raw).ok_or_else(|| {
            ApiError(Error::invalid(
                "connect_uri must look like homestead-relay://front.example:7835?fp=<fingerprint>",
            ))
        })?;
        parsed.domain
    } else {
        let d = field(&body, "domain")?.trim_end_matches('.').to_lowercase();
        if !d.contains('.') || d.contains(['/', ':', ' ']) {
            return Err(ApiError(Error::invalid(
                "the domain looks like example.com",
            )));
        }
        d
    };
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
                        invite_code: String::new(),
                        connect_uri: String::new(),
                    };
                    save(&h, &s, "cloudflare")?;
                    Ok(out)
                })
            }
            "shared" => (|| -> homestead_core::Result<Value> {
                progress("Checking the front door link");
                let connect_uri = body["connect_uri"].as_str().unwrap_or("").trim().to_string();
                let certificates = body
                    .get("certificates")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("acme")
                    .to_string();
                let s = Settings {
                    kind: "relay".into(),
                    relay: String::new(),
                    name: name.clone(),
                    domain: String::new(),
                    certificates,
                    fingerprint: String::new(),
                    invite_code: String::new(),
                    connect_uri,
                }
                .validate()?;
                save(&h, &s, "shared")?;
                Ok(json!({"origin": s.origin()}))
            })(),
            _ => crate::digitalocean::set_up(&h, &body, &domain, &name, &progress),
        };
        let result = result.and_then(|out| {
            if h.has_front_door_runtime() {
                progress("Opening your front door");
                h.apply_front_door().map_err(Error::Internal)?;
                if provider != "cloudflare" {
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while Instant::now() < deadline {
                        let st = h.front_door.status();
                        match st["state"].as_str() {
                            Some("connected") => break,
                            Some("error") => {
                                if provider == "shared" {
                                    let why = st["error"]
                                        .as_str()
                                        .unwrap_or("couldn't connect to the front door")
                                        .to_string();
                                    h.store.put_setting("front_door", "")?;
                                    h.store.put_setting("front_door_provider", "")?;
                                    h.store.put_setting("remote_access", "local")?;
                                    let _ = h.apply_front_door();
                                    return Err(Error::FailedPrecondition(why));
                                }
                                break;
                            }
                            _ => std::thread::sleep(Duration::from_millis(50)),
                        }
                    }
                }
            }
            Ok(out)
        });
        let mut job = h.front_door.job.lock().expect("front door lock");
        match result {
            Ok(out) => {
                job["state"] = "done".into();
                job["result"] = out;
                job["restart_needed"] = (!h.has_front_door_runtime()).into();
            }
            Err(e) => {
                job["state"] = "failed".into();
                job["error"] = e.to_string().into();
            }
        }
    });
    get_json(&hub)
}

/// Saves the front door's settings and turns it on.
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
        h.store.put_setting("remote_access", "local")?;
        if h.has_front_door_runtime() {
            h.apply_front_door().map_err(Error::Internal)?;
        }
        Ok(())
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    result?;
    *hub.front_door.job.lock().expect("front door lock") = json!({
        "action": "remove",
        "state": "done",
        "restart_needed": !hub.has_front_door_runtime(),
    });
    get_json(&hub)
}

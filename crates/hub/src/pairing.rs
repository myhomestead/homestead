//! 6-digit Home Wi-Fi device pairing.
//!
//! Browsers on plain HTTP `.local` origins cannot use WebAuthn passkeys
//! (because `.local` over HTTP is not a Secure Context). Device pairing lets a
//! phone or tablet request a short-lived 6-digit code (`482-917`) and wait
//! while an admin taps **Approve** on their Homestead computer.
//!
//! | Method | Route | Caller |
//! | --- | --- | --- |
//! | Start pairing | `POST /v1/device-pairings` | Unauthenticated (rate-limited) |
//! | List pending | `GET /v1/device-pairings` | Admin |
//! | Approve | `POST /v1/device-pairings/{id}:approve` | Admin |
//! | Deny | `POST /v1/device-pairings/{id}:deny` | Admin |
//! | Poll / claim session | `POST /v1/device-pairings/{id}:claim` | Requesting device (needs `poll_secret`) |

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap};
use chrono::Utc;
use homestead_core::auth::hash_secret;
use homestead_core::{ids, Error};
use serde_json::{json, Value};

use crate::auth::{self, Auth};
use crate::{ok_json, ApiError, ApiResult, AppState};

/// Pairings expire automatically after 5 minutes.
const PAIRING_TTL: Duration = Duration::from_secs(300);
/// Cap pending pairings in memory to prevent resource exhaustion.
const MAX_PAIRINGS: usize = 64;
const TEN_MINUTES: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
enum PairingState {
    Pending,
    Approved { person: String },
    Denied,
}

#[derive(Debug, Clone)]
struct PairingEntry {
    id: String,
    code: String,
    poll_secret_hash: String,
    device_name: String,
    network: String,
    create_time: String,
    created_at: Instant,
    state: PairingState,
}

impl PairingEntry {
    fn remaining_secs(&self) -> u64 {
        PAIRING_TTL
            .checked_sub(self.created_at.elapsed())
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn is_expired(&self) -> bool {
        self.created_at.elapsed() >= PAIRING_TTL
    }
}

/// In-memory store for short-lived 6-digit device pairing requests.
#[derive(Default)]
pub struct DevicePairings {
    entries: Mutex<HashMap<String, PairingEntry>>,
}

impl DevicePairings {
    fn prune_locked(map: &mut HashMap<String, PairingEntry>) {
        map.retain(|_, e| !e.is_expired());
    }
}

fn format_code(raw: u32) -> String {
    let n = raw % 1_000_000;
    format!("{:03}-{:03}", n / 1000, n % 1000)
}

fn friendly_device_from_ua(ua: &str) -> &'static str {
    let lower = ua.to_ascii_lowercase();
    if lower.contains("iphone") {
        "iPhone"
    } else if lower.contains("ipad") {
        "iPad"
    } else if lower.contains("android") {
        "Android device"
    } else if lower.contains("macintosh") || lower.contains("mac os") {
        "Mac"
    } else if lower.contains("windows") {
        "Windows PC"
    } else if lower.contains("linux") {
        "Linux device"
    } else {
        "Browser"
    }
}

fn sanitize_device_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Browser".to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_remote_transport(headers: &HeaderMap) -> bool {
    headers.get("x-homestead-via-front-door").is_some()
        || headers.get("x-homestead-via-tailscale").is_some()
}

fn is_via_front_door(headers: &HeaderMap) -> bool {
    is_remote_transport(headers)
}

fn normalize_code_digits(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_digit()).collect()
}

/// `POST /v1/device-pairings`: starts a short-lived 6-digit pairing ceremony.
/// Restricted to local network / Home Wi-Fi only (blocked over the remote front door).
pub async fn create(
    State(hub): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    if is_via_front_door(&headers) {
        return Err(ApiError(Error::PermissionDenied(
            "device pairing codes only work on your home Wi-Fi".into(),
        )));
    }
    if hub.store.needs_setup()? {
        return Err(ApiError(Error::FailedPrecondition(
            "finish setting up your Homestead first".into(),
        )));
    }
    let ip = auth::client_ip(&headers);
    hub.limiter_check(&format!("pairing-start:{ip}"), 10, TEN_MINUTES)?;
    hub.limiter_check("pairing-start-global", 50, TEN_MINUTES)?;

    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let raw_name = body
        .get("device_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| friendly_device_from_ua(ua));
    let device_name = sanitize_device_name(raw_name);
    let network = "Home Wi-Fi".to_string();

    let id = format!("dp_{}", ids::random(12));
    let poll_secret = ids::random(32);
    let poll_secret_hash = hash_secret(&poll_secret);
    let create_time = Utc::now().to_rfc3339();

    let code = {
        let mut map = hub.pairings.entries.lock().expect("pairings lock");
        DevicePairings::prune_locked(&mut map);
        if map.len() >= MAX_PAIRINGS {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, e)| e.created_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        // Avoid colliding 6-digit codes among currently active pairings.
        let mut candidate = format_code(rand::random::<u32>());
        for _ in 0..8 {
            if !map.values().any(|e| e.code == candidate) {
                break;
            }
            candidate = format_code(rand::random::<u32>());
        }
        let entry = PairingEntry {
            id: id.clone(),
            code: candidate.clone(),
            poll_secret_hash,
            device_name: device_name.clone(),
            network: network.clone(),
            create_time: create_time.clone(),
            created_at: Instant::now(),
            state: PairingState::Pending,
        };
        map.insert(id.clone(), entry);
        candidate
    };

    hub.store
        .log_auth("device-pairing", "pairing.start", &format!("{device_name} ({network})"))?;

    ok_json(json!({
        "id": id,
        "code": code,
        "poll_secret": poll_secret,
        "device_name": device_name,
        "network": network,
        "expires_in": PAIRING_TTL.as_secs(),
        "create_time": create_time,
    }))
}

/// `GET /v1/device-pairings` (admin only): lists pending pairing requests waiting for
/// number-matching approval. Neither `code` nor `poll_secret` is returned so an admin
/// must read the 6-digit code directly off the waiting device.
pub async fn list(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let mut results = {
        let mut map = hub.pairings.entries.lock().expect("pairings lock");
        DevicePairings::prune_locked(&mut map);
        map.values()
            .filter(|e| matches!(e.state, PairingState::Pending))
            .cloned()
            .collect::<Vec<_>>()
    };
    results.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    let items: Vec<Value> = results
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "device_name": e.device_name,
                "network": e.network,
                "create_time": e.create_time,
                "expires_in": e.remaining_secs(),
            })
        })
        .collect();
    ok_json(json!({ "results": items }))
}

/// `POST /v1/device-pairings/{id}:approve|deny|claim`
pub async fn method(
    State(hub): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    let Some((id, action)) = raw.split_once(':') else {
        return Err(ApiError(Error::NotFound(format!(
            "no method on device-pairings/{raw}"
        ))));
    };
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    match action {
        "approve" => {
            let who = auth::require(&hub, &headers)?;
            who.require_admin()?;
            let ip = auth::client_ip(&headers);
            hub.limiter_check(&format!("pairing-approve:{ip}:{id}"), 10, TEN_MINUTES)?;

            let provided_code = body
                .get("code")
                .and_then(Value::as_str)
                .map(normalize_code_digits)
                .filter(|s| s.len() == 6)
                .ok_or_else(|| {
                    ApiError(Error::invalid(
                        "enter the 6-digit code shown on the waiting device",
                    ))
                })?;

            let target_person = match body.get("person").and_then(Value::as_str).map(str::trim) {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => who.path(),
            };
            let person_id = target_person
                .strip_prefix("people/")
                .ok_or_else(|| ApiError(Error::invalid("person must look like people/<id>")))?;
            // Confirm the person exists and has not been soft-deleted.
            let rec = hub.store.get("people", person_id)?;
            if rec.delete_time.is_some() {
                return Err(ApiError(Error::FailedPrecondition(
                    "that person has been removed from this Homestead".into(),
                )));
            }

            let device_name = {
                let mut map = hub.pairings.entries.lock().expect("pairings lock");
                DevicePairings::prune_locked(&mut map);
                let entry = map.get_mut(id).ok_or_else(|| {
                    ApiError(Error::NotFound(
                        "that pairing code expired or was already used".into(),
                    ))
                })?;
                if !matches!(entry.state, PairingState::Pending) {
                    return Err(ApiError(Error::FailedPrecondition(
                        "that pairing code was already decided".into(),
                    )));
                }
                let expected_digits = normalize_code_digits(&entry.code);
                if hash_secret(&provided_code) != hash_secret(&expected_digits) {
                    return Err(ApiError(Error::PermissionDenied(
                        "that 6-digit code doesn't match the waiting device".into(),
                    )));
                }
                entry.state = PairingState::Approved {
                    person: target_person.clone(),
                };
                entry.device_name.clone()
            };

            hub.store.log_auth(
                &who.path(),
                "pairing.approve",
                &format!("{target_person} ({device_name})"),
            )?;

            ok_json(json!({
                "id": id,
                "state": "approved",
                "person": target_person,
            }))
        }
        "deny" => {
            let who = auth::require(&hub, &headers)?;
            who.require_admin()?;
            let device_name = {
                let mut map = hub.pairings.entries.lock().expect("pairings lock");
                DevicePairings::prune_locked(&mut map);
                let entry = map.get_mut(id).ok_or_else(|| {
                    ApiError(Error::NotFound(
                        "that pairing code expired or was already used".into(),
                    ))
                })?;
                if !matches!(entry.state, PairingState::Pending) {
                    return Err(ApiError(Error::FailedPrecondition(
                        "that pairing code was already decided".into(),
                    )));
                }
                entry.state = PairingState::Denied;
                entry.device_name.clone()
            };
            hub.store
                .log_auth(&who.path(), "pairing.deny", &device_name)?;
            ok_json(json!({
                "id": id,
                "state": "denied",
            }))
        }
        "claim" => {
            if is_via_front_door(&headers) {
                return Err(ApiError(Error::PermissionDenied(
                    "device pairing codes only work on your home Wi-Fi".into(),
                )));
            }
            let ip = auth::client_ip(&headers);
            hub.limiter_check(&format!("pairing-claim:{ip}"), 240, TEN_MINUTES)?;
            hub.limiter_check("pairing-claim-global", 1000, TEN_MINUTES)?;

            let secret = body
                .get("poll_secret")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| ApiError(Error::invalid("poll_secret is required")))?;
            let secret_hash = hash_secret(secret);
            let set_cookie = body
                .get("set_cookie")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let outcome = {
                let mut map = hub.pairings.entries.lock().expect("pairings lock");
                DevicePairings::prune_locked(&mut map);
                let Some(entry) = map.get(id) else {
                    return Err(ApiError(Error::NotFound(
                        "that pairing code expired; request a new one".into(),
                    )));
                };
                if entry.poll_secret_hash != secret_hash {
                    return Err(ApiError(Error::PermissionDenied(
                        "invalid pairing secret".into(),
                    )));
                }
                match &entry.state {
                    PairingState::Pending => ClaimOutcome::Pending(entry.remaining_secs()),
                    PairingState::Denied => {
                        map.remove(id);
                        ClaimOutcome::Denied
                    }
                    PairingState::Approved { person } => {
                        let person = person.clone();
                        let device_name = entry.device_name.clone();
                        map.remove(id);
                        ClaimOutcome::Approved {
                            person,
                            device_name,
                        }
                    }
                }
            };

            match outcome {
                ClaimOutcome::Pending(remaining) => ok_json(json!({
                    "state": "pending",
                    "expires_in": remaining,
                })),
                ClaimOutcome::Denied => ok_json(json!({
                    "state": "denied",
                })),
                ClaimOutcome::Approved {
                    person,
                    device_name,
                } => {
                    let session = hub.store.start_session(&person, Some(&device_name))?;
                    hub.store.log_auth(&person, "session.start", &person)?;
                    hub.store.log_auth(&person, "pairing.claim", &device_name)?;
                    let payload = json!({
                        "state": "approved",
                        "session": session,
                    });
                    if set_cookie {
                        return auth::with_cookie(
                            &hub,
                            &payload,
                            Some(&session.token),
                            homestead_core::auth::SESSION_SECONDS,
                        );
                    }
                    ok_json(payload)
                }
            }
        }
        other => Err(ApiError(Error::NotFound(format!(
            "no method named device-pairings:{other}"
        )))),
    }
}

enum ClaimOutcome {
    Pending(u64),
    Denied,
    Approved { person: String, device_name: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_always_six_digits_with_hyphen() {
        for sample in [0, 7, 42, 999, 1000, 482_917, 999_999, u32::MAX] {
            let code = format_code(sample);
            assert_eq!(code.len(), 7, "code={code}");
            assert_eq!(&code[3..4], "-");
            assert!(code[..3].chars().all(|c| c.is_ascii_digit()));
            assert!(code[4..].chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn friendly_ua_names() {
        assert_eq!(
            friendly_device_from_ua("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)"),
            "iPhone"
        );
        assert_eq!(
            friendly_device_from_ua("Mozilla/5.0 (Linux; Android 14; Pixel 8)"),
            "Android device"
        );
        assert_eq!(friendly_device_from_ua(""), "Browser");
    }
}

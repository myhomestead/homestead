//! Official OpenAI "Sign in with ChatGPT" open-source OAuth 2.0 + PKCE flow
//! for ChatGPT Plus/Pro plan usage against the public OpenAI Responses API.
//!
//! Follows OpenAI's documented open-source contract:
//! - Persistent `ext_agent_host_id` (`urn:uuid:...`) stored in the `0o600` AI sidecar
//! - Initial registration with `client_id=dynamic_agent_client` and `agent_name_hint=Homestead`
//! - Reauthorization reuses the saved issued `client_id` (without `agent_name_hint`)
//! - Loopback callback strictly on `http://127.0.0.1:<port>/auth/callback` (never `localhost`)
//! - RS256 ID-token signature + issuer/audience/expiry/nonce verification via JWKS
//! - Checks granted `chatgpt.tokens.use.direct` scope before permitting inference
//! - Serialized refresh-token renewal and RFC 7009 revocation on sign-out

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use base64::Engine;
use homestead_core::{ChatGptProfile, Error};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const DEFAULT_AUTH_BASE: &str = "https://auth.openai.com";
const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";
const DEFAULT_RESOURCE: &str = "https://api.openai.com/v1";
const PLAN_USAGE_SCOPE: &str = "chatgpt.tokens.use.direct";
const REQUESTED_SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const AGENT_NAME_HINT: &str = "Homestead";
pub const MANAGE_USAGE_URL: &str = "https://chatgpt.com/#settings/Usage";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

static REFRESH_LOCK: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();

/// Hub-scoped runtime state for OpenAI Sign in with ChatGPT flows.
#[derive(Default)]
pub struct OpenAiSiwcState {
    attempt: Mutex<Option<AttemptStatus>>,
}

#[derive(Debug, Clone, Serialize)]
struct AttemptStatus {
    attempt_id: String,
    /// `"pending" | "completed" | "failed"`
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sharing_enabled: Option<bool>,
}

fn auth_base_for_store(store: &homestead_core::Store) -> String {
    store
        .setting("openai_siwc_auth_base")
        .ok()
        .flatten()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_AUTH_BASE.to_string())
}

fn auth_base(hub: &Hub) -> String {
    auth_base_for_store(&hub.store)
}

pub(crate) fn api_base_for_store(store: &homestead_core::Store) -> String {
    store
        .setting("openai_siwc_api_base")
        .ok()
        .flatten()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
}

pub(crate) fn api_base(hub: &Hub) -> String {
    api_base_for_store(&hub.store)
}

fn resource_uri_for_store(store: &homestead_core::Store) -> String {
    store
        .setting("openai_siwc_resource")
        .ok()
        .flatten()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RESOURCE.to_string())
}

fn resource_uri(hub: &Hub) -> String {
    resource_uri_for_store(&hub.store)
}

pub(crate) fn has_active_plan_sharing(store: &homestead_core::Store) -> bool {
    store
        .chatgpt_auth()
        .ok()
        .and_then(|a| a.active_profile().cloned())
        .is_some_and(|p| p.sharing_enabled && p.has_tokens())
}

/// Returns the preferred OpenAI model slug for built-in ChatGPT App Studio sessions.
pub(crate) fn preferred_studio_model(hub: &Hub) -> String {
    if let Ok(settings) = hub.store.ai_settings() {
        let using_siwc = settings
            .cloud_provider
            .as_ref()
            .is_some_and(|c| c.kind == "openai" && c.auth_mode == "chatgpt_signin");
        if using_siwc {
            for tier in [&settings.tiers.smart, &settings.tiers.fast] {
                if tier.provider == "cloud" && !tier.model.trim().is_empty() {
                    return tier.model.trim().to_string();
                }
            }
        }
    }
    "gpt-4o".to_string()
}

fn pick_default_chatgpt_model(hub: &Hub) -> String {
    if let Ok(models) = fetch_chatgpt_models(hub) {
        let ids: Vec<&str> = models
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .collect();
        for preferred in ["gpt-5", "gpt-5-mini", "gpt-4o", "gpt-4.1"] {
            if let Some(found) = ids.iter().find(|id| **id == preferred || id.starts_with(&format!("{preferred}-"))) {
                return (*found).to_string();
            }
        }
        if let Some(first) = ids.first() {
            return (*first).to_string();
        }
    }
    "gpt-4o".to_string()
}

/// After a successful Sign in with ChatGPT OAuth flow with plan usage enabled,
/// automatically wire up default AI tiers (if still off) and select `"chatgpt"`
/// as the default agent (if none is explicitly chosen yet) so setup is truly 1-click.
fn auto_configure_after_connect(hub: &Hub) {
    if let Ok(mut settings) = hub.store.ai_settings() {
        let should_configure_cloud = settings.mode == "off"
            || settings.cloud_provider.is_none()
            || settings
                .cloud_provider
                .as_ref()
                .is_some_and(|c| c.kind == "openai" && c.auth_mode == "chatgpt_signin");
        if should_configure_cloud {
            let needs_any_tier = settings.tiers.fast.provider == "off"
                || settings.tiers.fast.model.trim().is_empty()
                || settings.tiers.smart.provider == "off"
                || settings.tiers.smart.model.trim().is_empty()
                || settings.tiers.vision.provider == "off"
                || settings.tiers.vision.model.trim().is_empty();
            if settings.cloud_provider.is_none() || needs_any_tier {
                let model = pick_default_chatgpt_model(hub);
                settings.cloud_provider = Some(homestead_core::ai::CloudProviderConfig {
                    kind: "openai".to_string(),
                    auth_mode: "chatgpt_signin".to_string(),
                    base_url: None,
                    has_api_key: false,
                });
                for tier in [
                    &mut settings.tiers.fast,
                    &mut settings.tiers.smart,
                    &mut settings.tiers.vision,
                ] {
                    if tier.provider == "off" || tier.model.trim().is_empty() {
                        tier.provider = "cloud".to_string();
                        tier.model = model.clone();
                    }
                }
                let has_local = [
                    &settings.tiers.fast,
                    &settings.tiers.smart,
                    &settings.tiers.vision,
                ]
                .iter()
                .any(|t| t.provider == "local" && !t.model.trim().is_empty());
                settings.mode = if has_local {
                    "hybrid".to_string()
                } else {
                    "cloud".to_string()
                };
                let _ = hub.store.set_ai_settings(&settings, None);
            }
        }
    }
    let current_default = hub
        .store
        .setting(crate::harnesses::SETTING_DEFAULT_AGENT)
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if current_default.is_empty() {
        let _ = hub
            .store
            .put_setting(crate::harnesses::SETTING_DEFAULT_AGENT, "chatgpt");
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(url_decode(k), url_decode(v));
    }
    map
}

fn random_urlsafe(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&buf)
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn profile_public(p: &ChatGptProfile, active_id: Option<&str>) -> Value {
    json!({
        "client_id": p.client_id,
        "email": p.email,
        "subject": p.subject,
        "sharing_enabled": p.sharing_enabled,
        "has_tokens": p.has_tokens(),
        "active": active_id == Some(p.client_id.as_str()),
        "saved_at": p.saved_at,
    })
}

/// Summary object embedded in `GET /v1/homestead/ai-settings` and
/// `GET /v1/homestead/ai-settings/openai-signin`. Never includes raw tokens.
pub(crate) fn status_json(hub: &Hub) -> Result<Value, Error> {
    let auth = hub.store.chatgpt_auth()?;
    let active_id = auth.active_client_id.as_deref();
    let active = auth.active_profile();
    let connected = active.is_some_and(|p| p.has_tokens());
    let sharing_enabled = active.is_some_and(|p| p.sharing_enabled && p.has_tokens());
    let profiles: Vec<Value> = auth
        .profiles
        .iter()
        .map(|p| profile_public(p, active_id))
        .collect();
    let attempt = hub.openai_siwc.attempt.lock().expect("siwc lock").clone();
    Ok(json!({
        "connected": connected,
        "sharing_enabled": sharing_enabled,
        "active_profile": active.map(|p| profile_public(p, active_id)),
        "profiles": profiles,
        "attempt": attempt,
        "manage_usage_url": MANAGE_USAGE_URL,
    }))
}

/// `GET /v1/homestead/ai-settings/openai-signin` (admins only).
pub async fn get_status(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    ok_json(status_json(&hub)?)
}

/// `POST /v1/homestead/ai-settings/openai-signin:start` (admins, local/Home Wi-Fi only).
///
/// Starts an ephemeral `http://127.0.0.1:<port>/auth/callback` loopback listener
/// and returns the OpenAI authorization URL for the browser to open.
pub async fn start_signin(
    State(hub): State<AppState>,
    Auth(who): Auth,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    if headers.get("x-homestead-via-front-door").is_some() {
        return Err(ApiError(Error::PermissionDenied(
            "Sign in with ChatGPT uses a local loopback callback and must be started from your Homestead computer (or use an OpenAI API key remotely)".into(),
        )));
    }
    let body = if body.is_empty() {
        json!({})
    } else {
        crate::parse_json(&body)?
    };
    let profile_id = body
        .get("profile_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let new_profile = body
        .get("new_profile")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let force_consent = body
        .get("force_consent")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let host_id = hub.store.ensure_chatgpt_host_id()?;
    let existing_auth = hub.store.chatgpt_auth()?;
    let existing_profile: Option<ChatGptProfile> = if new_profile {
        None
    } else if let Some(pid) = profile_id {
        existing_auth
            .profiles
            .into_iter()
            .find(|p| p.client_id == pid)
    } else {
        existing_auth.active_profile().cloned()
    };

    // Prefer port 1455 (standard Codex/SIWC loopback port), falling back to an ephemeral port.
    let listener = match TcpListener::bind("127.0.0.1:1455").await {
        Ok(l) => l,
        Err(_) => TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| ApiError(Error::Internal(format!("can't bind loopback callback: {e}"))))?,
    };
    let port = listener
        .local_addr()
        .map_err(|e| ApiError(Error::Internal(e.to_string())))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/auth/callback");

    let state_param = random_urlsafe(24);
    let nonce = random_urlsafe(24);
    let verifier = random_urlsafe(48);
    let challenge = pkce_challenge(&verifier);
    let attempt_id = format!("siwc_{}", homestead_core::ids::random(10));

    let base = auth_base(&hub);
    let resource = resource_uri(&hub);

    let mut params: Vec<(&str, String)> = Vec::new();
    let is_new_registration = existing_profile.is_none();
    if let Some(ref prof) = existing_profile {
        params.push(("client_id", prof.client_id.clone()));
        if !prof.id_token.is_empty() {
            params.push(("id_token_hint", prof.id_token.clone()));
        }
        if !prof.email.is_empty() {
            params.push(("login_hint", prof.email.clone()));
        }
        if force_consent {
            params.push(("prompt", "consent".to_string()));
        }
    } else {
        params.push(("client_id", "dynamic_agent_client".to_string()));
        params.push(("agent_name_hint", AGENT_NAME_HINT.to_string()));
    }
    params.push(("ext_agent_host_id", host_id));
    params.push(("response_type", "code".to_string()));
    params.push(("redirect_uri", redirect_uri.clone()));
    params.push(("scope", REQUESTED_SCOPES.to_string()));
    params.push(("resource", resource.clone()));
    params.push(("state", state_param.clone()));
    params.push(("nonce", nonce.clone()));
    params.push(("code_challenge_method", "S256".to_string()));
    params.push(("code_challenge", challenge));

    let query = params
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let authorize_url = format!("{base}/api/accounts/authorize?{query}");

    {
        let mut slot = hub.openai_siwc.attempt.lock().expect("siwc lock");
        *slot = Some(AttemptStatus {
            attempt_id: attempt_id.clone(),
            state: "pending".to_string(),
            error: None,
            email: None,
            sharing_enabled: None,
        });
    }

    let hub_bg = hub.clone();
    let attempt_bg = attempt_id.clone();
    let redirect_bg = redirect_uri.clone();
    let actor_path = who.path();
    tokio::spawn(async move {
        let outcome = run_callback_listener(
            hub_bg.clone(),
            listener,
            CallbackExpectation {
                state: state_param,
                nonce,
                verifier,
                redirect_uri: redirect_bg,
                auth_base: base,
                resource,
                expected_client_id: existing_profile.as_ref().map(|p| p.client_id.clone()),
                expected_subject: existing_profile
                    .as_ref()
                    .map(|p| p.subject.clone())
                    .filter(|s| !s.is_empty()),
                is_new_registration,
                actor_path,
            },
        )
        .await;
        let mut slot = hub_bg.openai_siwc.attempt.lock().expect("siwc lock");
        if slot.as_ref().is_some_and(|a| a.attempt_id == attempt_bg) {
            match outcome {
                Ok(prof) => {
                    *slot = Some(AttemptStatus {
                        attempt_id: attempt_bg,
                        state: "completed".to_string(),
                        error: None,
                        email: Some(prof.email),
                        sharing_enabled: Some(prof.sharing_enabled),
                    });
                }
                Err(msg) => {
                    *slot = Some(AttemptStatus {
                        attempt_id: attempt_bg,
                        state: "failed".to_string(),
                        error: Some(msg),
                        email: None,
                        sharing_enabled: None,
                    });
                }
            }
        }
    });

    ok_json(json!({
        "attempt_id": attempt_id,
        "authorize_url": authorize_url,
        "callback_url": redirect_uri,
        "state": "pending",
    }))
}

/// `POST /v1/homestead/ai-settings/openai-signin:select` (admins only).
pub async fn select_profile(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let client_id = body
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError(Error::invalid("client_id is required")))?;
    let found = hub.store.update_chatgpt_auth(|auth| {
        if auth.profiles.iter().any(|p| p.client_id == client_id) {
            auth.active_client_id = Some(client_id.to_string());
            true
        } else {
            false
        }
    })?;
    if !found {
        return Err(ApiError(Error::NotFound(format!(
            "no saved ChatGPT account with client_id \"{client_id}\""
        ))));
    }
    hub.store
        .log_auth(&who.path(), "openai_signin.select", "homestead/ai-settings")?;
    ok_json(status_json(&hub)?)
}

/// `POST /v1/homestead/ai-settings/openai-signin:signOut` (admins only).
///
/// Revokes the active (or specified) profile's refresh token at OpenAI per
/// RFC 7009 and clears its local tokens while retaining the issued `client_id`
/// and `ext_agent_host_id` so returning sign-in does not register a duplicate app.
pub async fn sign_out(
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
    let requested_id = body
        .get("client_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let forget = body.get("forget").and_then(Value::as_bool).unwrap_or(false);

    let auth = hub.store.chatgpt_auth()?;
    let target = if let Some(ref id) = requested_id {
        auth.profiles.iter().find(|p| &p.client_id == id).cloned()
    } else {
        auth.active_profile().cloned()
    };

    let mut remote_revoked = false;
    if let Some(ref prof) = target {
        if !prof.refresh_token.is_empty() && !prof.client_id.is_empty() {
            let base = auth_base(&hub);
            let cid = prof.client_id.clone();
            let rt = prof.refresh_token.clone();
            remote_revoked =
                tokio::task::spawn_blocking(move || revoke_refresh_token(&base, &cid, &rt))
                    .await
                    .unwrap_or(false);
        }
        let target_id = prof.client_id.clone();
        hub.store.update_chatgpt_auth(|a| {
            if forget {
                a.profiles.retain(|p| p.client_id != target_id);
            } else if let Some(p) = a.profiles.iter_mut().find(|p| p.client_id == target_id) {
                p.access_token.clear();
                p.refresh_token.clear();
                p.id_token.clear();
                p.expires_at = 0;
                p.scopes.clear();
                p.sharing_enabled = false;
            }
            if a.active_client_id.as_deref() == Some(target_id.as_str()) {
                a.active_client_id = a
                    .profiles
                    .iter()
                    .find(|p| p.has_tokens())
                    .map(|p| p.client_id.clone());
            }
        })?;
        hub.store.log_auth(
            &who.path(),
            "openai_signin.sign_out",
            "homestead/ai-settings",
        )?;
        if !has_active_plan_sharing(&hub.store)
            && hub
                .store
                .setting(crate::harnesses::SETTING_DEFAULT_AGENT)
                .ok()
                .flatten()
                .as_deref()
                == Some("chatgpt")
        {
            let _ = hub
                .store
                .put_setting(crate::harnesses::SETTING_DEFAULT_AGENT, "");
        }
    }
    let mut out = status_json(&hub)?;
    out["remote_revoked"] = remote_revoked.into();
    ok_json(out)
}

#[derive(Deserialize)]
pub struct CloudModelsQuery {
    provider: Option<String>,
    auth_mode: Option<String>,
}

/// `GET /v1/homestead/ai-settings/cloud-models` (admins only).
///
/// Returns model choices for OpenAI (live `/v1/models` catalog for Sign in with
/// ChatGPT or API key), Claude (Anthropic), or Gemini (Google).
pub async fn cloud_models(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Query(q): Query<CloudModelsQuery>,
) -> ApiResult {
    who.require_admin()?;
    let settings = hub.store.ai_settings()?;
    let provider = q
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| settings.cloud_provider.as_ref().map(|c| c.kind.clone()))
        .unwrap_or_else(|| "openai".to_string());
    let auth_mode = q
        .auth_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            settings
                .cloud_provider
                .as_ref()
                .map(|c| c.auth_mode.clone())
        })
        .unwrap_or_else(|| "api_key".to_string());

    if provider == "openai" && auth_mode == "chatgpt_signin" {
        let hub_clone = hub.clone();
        let res = tokio::task::spawn_blocking(move || fetch_chatgpt_models(&hub_clone))
            .await
            .map_err(|e| ApiError(Error::Internal(e.to_string())))?;
        return match res {
            Ok(models) => ok_json(json!({
                "provider": "openai",
                "auth_mode": "chatgpt_signin",
                "source": "live",
                "models": models,
            })),
            Err(e) => ok_json(json!({
                "provider": "openai",
                "auth_mode": "chatgpt_signin",
                "source": "unavailable",
                "error": e,
                "models": [],
            })),
        };
    }

    let curated = curated_models_for(&provider);
    ok_json(json!({
        "provider": provider,
        "auth_mode": auth_mode,
        "source": "curated",
        "models": curated,
    }))
}

fn curated_models_for(provider: &str) -> Vec<Value> {
    match provider {
        "anthropic" => vec![
            json!({"id": "claude-haiku-4-5", "display_name": "Claude Haiku 4.5 (Fast)", "tier": "fast"}),
            json!({"id": "claude-sonnet-4-6", "display_name": "Claude Sonnet 4.6 (Smart / Vision)", "tier": "smart"}),
            json!({"id": "claude-opus-4-6", "display_name": "Claude Opus 4.6 (Deep reasoning)", "tier": "smart"}),
        ],
        "gemini" => vec![
            json!({"id": "gemini-2.5-flash", "display_name": "Gemini 2.5 Flash (Fast / Vision)", "tier": "fast"}),
            json!({"id": "gemini-2.5-pro", "display_name": "Gemini 2.5 Pro (Smart / Vision)", "tier": "smart"}),
        ],
        "openai" => vec![
            json!({"id": "gpt-4o-mini", "display_name": "GPT-4o mini (Fast / Vision)", "tier": "fast"}),
            json!({"id": "gpt-4o", "display_name": "GPT-4o (Smart / Vision)", "tier": "smart"}),
            json!({"id": "o4-mini", "display_name": "o4-mini (Reasoning)", "tier": "smart"}),
        ],
        _ => vec![],
    }
}

struct CallbackExpectation {
    state: String,
    nonce: String,
    verifier: String,
    redirect_uri: String,
    auth_base: String,
    resource: String,
    expected_client_id: Option<String>,
    expected_subject: Option<String>,
    is_new_registration: bool,
    actor_path: String,
}

async fn run_callback_listener(
    hub: Arc<Hub>,
    listener: TcpListener,
    exp: CallbackExpectation,
) -> Result<ChatGptProfile, String> {
    let deadline = tokio::time::Instant::now() + CALLBACK_TIMEOUT;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err("Sign in with ChatGPT timed out waiting for the browser callback".into());
        }
        let accepted = tokio::time::timeout(deadline - now, listener.accept())
            .await
            .map_err(|_| {
                "Sign in with ChatGPT timed out waiting for the browser callback".to_string()
            })?
            .map_err(|e| format!("loopback accept failed: {e}"))?;
        let (mut stream, _) = accepted;
        let mut buf = [0u8; 8192];
        let n = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut buf)).await {
            Ok(Ok(n)) if n > 0 => n,
            _ => continue,
        };
        let req_str = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_str.lines().next().unwrap_or("");
        let target = first_line.split_whitespace().nth(1).unwrap_or("/");
        let (path, query_str) = target.split_once('?').unwrap_or((target, ""));
        if path != "/auth/callback" {
            let _ = write_html_response(&mut stream, 404, "Not found", "Nothing here.").await;
            continue;
        }
        let query = parse_query(query_str);
        if query.get("state").map(String::as_str) != Some(exp.state.as_str()) {
            let _ = write_html_response(
                &mut stream,
                400,
                "Sign-in mismatch",
                "The sign-in state did not match. Close this tab and try again from your Homestead.",
            )
            .await;
            return Err("OAuth state mismatch on callback".into());
        }
        if let Some(err_code) = query.get("error") {
            let desc = query
                .get("error_description")
                .cloned()
                .unwrap_or_else(|| err_code.clone());
            let _ = write_html_response(
                &mut stream,
                200,
                "Sign-in canceled",
                "ChatGPT sign-in was not completed. You can close this tab and return to your Homestead.",
            )
            .await;
            return Err(format!("ChatGPT sign-in declined ({err_code}): {desc}"));
        }
        let Some(code) = query.get("code").filter(|s| !s.is_empty()).cloned() else {
            let _ = write_html_response(
                &mut stream,
                400,
                "Missing code",
                "OpenAI did not return an authorization code. Close this tab and try again.",
            )
            .await;
            return Err("missing authorization code on callback".into());
        };
        let callback_client_id = query
            .get("client_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let issued_client_id = if exp.is_new_registration {
            match callback_client_id {
                Some(cid) if cid != "dynamic_agent_client" => cid,
                _ => {
                    let _ = write_html_response(
                        &mut stream,
                        400,
                        "Registration incomplete",
                        "OpenAI did not return an issued client ID. Close this tab and try again.",
                    )
                    .await;
                    return Err("new registration callback did not include an issued client_id".into());
                }
            }
        } else {
            let expected = exp
                .expected_client_id
                .clone()
                .ok_or_else(|| "missing expected client_id".to_string())?;
            if let Some(ref returned) = callback_client_id {
                if returned != &expected {
                    let _ = write_html_response(
                        &mut stream,
                        400,
                        "Client mismatch",
                        "Returned client ID did not match the selected ChatGPT account.",
                    )
                    .await;
                    return Err("callback client_id did not match selected account".into());
                }
            }
            expected
        };

        // Per OpenAI spec: retain the issued client_id before code exchange so
        // if exchange fails/expires, a retry reuses it rather than registering a duplicate app.
        if exp.is_new_registration {
            let cid_save = issued_client_id.clone();
            let _ = hub.store.update_chatgpt_auth(|a| {
                if !a.profiles.iter().any(|p| p.client_id == cid_save) {
                    a.profiles.push(ChatGptProfile {
                        client_id: cid_save,
                        ..ChatGptProfile::default()
                    });
                }
            });
        }

        let hub_ex = hub.clone();
        let cid_ex = issued_client_id.clone();
        let auth_base_ex = exp.auth_base.clone();
        let redirect_ex = exp.redirect_uri.clone();
        let resource_ex = exp.resource.clone();
        let verifier_ex = exp.verifier.clone();
        let nonce_ex = exp.nonce.clone();
        let expected_sub = exp.expected_subject.clone();
        let actor = exp.actor_path.clone();

        let exchanged = tokio::task::spawn_blocking(move || {
            exchange_and_verify(
                &hub_ex,
                &auth_base_ex,
                &cid_ex,
                &code,
                &verifier_ex,
                &redirect_ex,
                &resource_ex,
                &nonce_ex,
                expected_sub.as_deref(),
                &actor,
            )
        })
        .await
        .map_err(|e| format!("token exchange task failed: {e}"))?;

        match exchanged {
            Ok(profile) => {
                let body_msg = if profile.sharing_enabled {
                    format!(
                        "Connected {} to your Homestead with ChatGPT plan usage enabled. You can close this tab.",
                        if profile.email.is_empty() {
                            "your ChatGPT account"
                        } else {
                            &profile.email
                        }
                    )
                } else {
                    "Signed in with ChatGPT, but ChatGPT plan usage was not enabled. Return to your Homestead to enable plan usage or use an API key.".to_string()
                };
                let _ = write_html_response(&mut stream, 200, "Connected to Homestead", &body_msg)
                    .await;
                return Ok(profile);
            }
            Err(err) => {
                let _ = write_html_response(
                    &mut stream,
                    400,
                    "Could not finish ChatGPT sign-in",
                    &err,
                )
                .await;
                return Err(err);
            }
        }
    }
}

async fn write_html_response(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    title: &str,
    message: &str,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{}</title>\
         <style>body{{font-family:system-ui,-apple-system,sans-serif;max-width:520px;margin:64px auto;padding:0 20px;color:#1b1f23;line-height:1.5}}h1{{font-size:20px}}</style>\
         </head><body><h1>{}</h1><p>{}</p></body></html>",
        esc(title),
        esc(title),
        esc(message)
    );
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

#[allow(clippy::too_many_arguments)]
fn exchange_and_verify(
    hub: &Hub,
    auth_base: &str,
    client_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    resource: &str,
    expected_nonce: &str,
    expected_subject: Option<&str>,
    actor_path: &str,
) -> Result<ChatGptProfile, String> {
    let token_url = format!("{auth_base}/api/accounts/oauth/token");
    let form = form_encode(&[
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("code_verifier", verifier),
        ("redirect_uri", redirect_uri),
        ("resource", resource),
    ]);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    let resp = agent
        .post(&token_url)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&form)
        .map_err(|e| format!("token exchange failed: {}", ureq_error_message(e)))?;
    let tok: Value = resp
        .into_json()
        .map_err(|e| format!("invalid token response JSON: {e}"))?;

    let id_token = tok
        .get("id_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ChatGPT did not return a verifiable id_token".to_string())?;
    let access_token = tok
        .get("access_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let refresh_token = tok
        .get("refresh_token")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let expires_in = tok.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
    let scopes: Vec<String> = tok
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_string)
        .collect();

    let claims = verify_id_token(auth_base, id_token, client_id, expected_nonce)?;
    if let Some(exp_sub) = expected_subject {
        if claims.sub != exp_sub {
            return Err(
                "signed-in ChatGPT account does not match the selected registration".into(),
            );
        }
    }

    let sharing_enabled =
        !access_token.is_empty() && scopes.iter().any(|s| s == PLAN_USAGE_SCOPE);
    let now = chrono::Utc::now().timestamp();
    let profile = ChatGptProfile {
        client_id: client_id.to_string(),
        subject: claims.sub,
        email: claims.email,
        issuer: claims.iss,
        id_token: id_token.to_string(),
        access_token,
        refresh_token,
        expires_at: now + expires_in,
        scopes,
        sharing_enabled,
        saved_at: homestead_core::timefmt::now(),
    };

    let saved = profile.clone();
    hub.store
        .update_chatgpt_auth(|a| {
            if let Some(slot) = a.profiles.iter_mut().find(|p| p.client_id == saved.client_id) {
                *slot = saved.clone();
            } else {
                a.profiles.push(saved.clone());
            }
            a.active_client_id = Some(saved.client_id.clone());
        })
        .map_err(|e| format!("failed saving ChatGPT credentials: {e}"))?;

    let _ = hub.store.log_auth(
        actor_path,
        "openai_signin.connect",
        "homestead/ai-settings",
    );
    if profile.sharing_enabled {
        auto_configure_after_connect(hub);
    }
    Ok(profile)
}

struct VerifiedIdentity {
    iss: String,
    sub: String,
    email: String,
}

fn verify_id_token(
    auth_base: &str,
    jwt: &str,
    expected_client_id: &str,
    expected_nonce: &str,
) -> Result<VerifiedIdentity, String> {
    let parts: Vec<&str> = jwt.split('.').collect();
    if parts.len() != 3 {
        return Err("malformed ID token".into());
    }
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header_bytes = b64
        .decode(parts[0])
        .map_err(|_| "invalid ID token header encoding".to_string())?;
    let payload_bytes = b64
        .decode(parts[1])
        .map_err(|_| "invalid ID token payload encoding".to_string())?;
    let sig_bytes = b64
        .decode(parts[2])
        .map_err(|_| "invalid ID token signature encoding".to_string())?;

    let header: Value = serde_json::from_slice(&header_bytes)
        .map_err(|_| "invalid ID token header JSON".to_string())?;
    let alg = header.get("alg").and_then(Value::as_str).unwrap_or("");
    if alg != "RS256" {
        return Err(format!("unsupported ID token algorithm \"{alg}\""));
    }
    let kid = header.get("kid").and_then(Value::as_str);

    // Verify RS256 signature against OpenAI's published JWKS.
    let jwks_url = format!("{auth_base}/.well-known/jwks.json");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();
    let jwks: Value = agent
        .get(&jwks_url)
        .call()
        .map_err(|e| format!("failed to fetch OpenAI JWKS: {}", ureq_error_message(e)))?
        .into_json()
        .map_err(|e| format!("invalid OpenAI JWKS JSON: {e}"))?;
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or_else(|| "OpenAI JWKS missing keys array".to_string())?;

    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let mut verified = false;
    for key in keys {
        if key.get("kty").and_then(Value::as_str) != Some("RSA") {
            continue;
        }
        if let Some(want_kid) = kid {
            if key.get("kid").and_then(Value::as_str) != Some(want_kid) {
                continue;
            }
        }
        let (Some(n_b64), Some(e_b64)) = (
            key.get("n").and_then(Value::as_str),
            key.get("e").and_then(Value::as_str),
        ) else {
            continue;
        };
        let (Ok(n), Ok(e)) = (b64.decode(n_b64), b64.decode(e_b64)) else {
            continue;
        };
        let pub_key = ring::signature::RsaPublicKeyComponents { n, e };
        if pub_key
            .verify(
                &ring::signature::RSA_PKCS1_2048_8192_SHA256,
                signing_input.as_bytes(),
                &sig_bytes,
            )
            .is_ok()
        {
            verified = true;
            break;
        }
    }
    if !verified {
        return Err("ID token signature could not be verified against OpenAI JWKS".into());
    }

    let claims: Value = serde_json::from_slice(&payload_bytes)
        .map_err(|_| "invalid ID token claims JSON".to_string())?;
    let iss = claims
        .get("iss")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_end_matches('/')
        .to_string();
    let expected_iss = auth_base.trim_end_matches('/');
    if iss != expected_iss {
        return Err(format!("unexpected ID token issuer \"{iss}\""));
    }
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_client_id,
        Some(Value::Array(arr)) => arr
            .iter()
            .any(|v| v.as_str() == Some(expected_client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err("ID token audience does not match issued client_id".into());
    }
    let exp = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or_else(|| "ID token missing exp claim".to_string())?;
    let now = chrono::Utc::now().timestamp();
    if exp <= now - 60 {
        return Err("ID token is expired".into());
    }
    let nonce = claims.get("nonce").and_then(Value::as_str).unwrap_or("");
    if nonce != expected_nonce {
        return Err("ID token nonce mismatch".into());
    }
    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "ID token missing sub claim".to_string())?
        .to_string();
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(VerifiedIdentity { iss, sub, email })
}

/// Returns a valid OAuth access token for the active ChatGPT profile, refreshing
/// it under a serialized lock if near expiry.
pub(crate) fn ensure_valid_access_token(hub: &Hub) -> Result<String, crate::ai::AiError> {
    ensure_valid_access_token_for_store(&hub.store)
}

/// Store-level serialized OAuth access-token lookup + refresh (used by `AiService`
/// so both hub-level and store-level invocations share identical refresh semantics).
pub(crate) fn ensure_valid_access_token_for_store(
    store: &homestead_core::Store,
) -> Result<String, crate::ai::AiError> {
    let lock = REFRESH_LOCK.get_or_init(|| Mutex::new(()));
    let _guard = lock.lock().expect("siwc refresh lock");
    let auth = store.chatgpt_auth()?;
    let Some(profile) = auth.active_profile().cloned() else {
        return Err(crate::ai::AiError::Unavailable(
            "Sign in with ChatGPT is not connected yet. Open Settings → AI models and click Continue with ChatGPT.".into(),
        ));
    };
    if !profile.sharing_enabled {
        return Err(crate::ai::AiError::PermissionDenied(
            "ChatGPT plan usage is not enabled on this connection. Reconnect with 'Use your ChatGPT plan' enabled or configure an API key.".into(),
        ));
    }
    let now = chrono::Utc::now().timestamp();
    if !profile.access_token.is_empty() && profile.expires_at > now + 60 {
        return Ok(profile.access_token);
    }
    if profile.refresh_token.is_empty() {
        return Err(crate::ai::AiError::Unavailable(
            "Your ChatGPT sign-in expired. Open Settings → AI models and click Continue with ChatGPT to reconnect.".into(),
        ));
    }

    let base = auth_base_for_store(store);
    let resource = resource_uri_for_store(store);
    let token_url = format!("{base}/api/accounts/oauth/token");
    // Per spec: omit `scope` on refresh to preserve the original grant.
    let form = form_encode(&[
        ("grant_type", "refresh_token"),
        ("client_id", &profile.client_id),
        ("refresh_token", &profile.refresh_token),
        ("resource", &resource),
    ]);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    match agent
        .post(&token_url)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&form)
    {
        Ok(resp) => {
            let tok: Value = resp.into_json().map_err(|e| {
                crate::ai::AiError::UpstreamError(format!("invalid refresh JSON: {e}"))
            })?;
            let new_access = tok
                .get("access_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    crate::ai::AiError::UpstreamError(
                        "OpenAI token refresh did not return an access_token".into(),
                    )
                })?
                .to_string();
            let new_refresh = tok
                .get("refresh_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| profile.refresh_token.clone());
            let new_id = tok
                .get("id_token")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| profile.id_token.clone());
            let expires_in = tok.get("expires_in").and_then(Value::as_i64).unwrap_or(3600);
            let new_scopes: Vec<String> = tok
                .get("scope")
                .and_then(Value::as_str)
                .map(|s| s.split_whitespace().map(str::to_string).collect())
                .unwrap_or_else(|| profile.scopes.clone());
            let still_sharing = new_scopes.iter().any(|s| s == PLAN_USAGE_SCOPE);
            let cid = profile.client_id.clone();
            store.update_chatgpt_auth(|a| {
                if let Some(slot) = a.profiles.iter_mut().find(|p| p.client_id == cid) {
                    slot.access_token = new_access.clone();
                    slot.refresh_token = new_refresh;
                    slot.id_token = new_id;
                    slot.expires_at = chrono::Utc::now().timestamp() + expires_in;
                    slot.scopes = new_scopes;
                    slot.sharing_enabled = still_sharing;
                    slot.saved_at = homestead_core::timefmt::now();
                }
            })?;
            if !still_sharing {
                return Err(crate::ai::AiError::PermissionDenied(
                    "ChatGPT plan usage permission was removed. Reconnect in Settings → AI models or configure an API key.".into(),
                ));
            }
            Ok(new_access)
        }
        Err(ureq::Error::Status(code, resp)) => {
            let body_txt = resp.into_string().unwrap_or_default();
            let err_code = serde_json::from_str::<Value>(&body_txt)
                .ok()
                .and_then(|v| {
                    v.get("error")
                        .and_then(|e| e.as_str().or_else(|| e.get("code").and_then(Value::as_str)))
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let terminal = matches!(
                err_code.as_str(),
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            );
            if terminal {
                let cid = profile.client_id.clone();
                let _ = store.update_chatgpt_auth(|a| {
                    if let Some(slot) = a.profiles.iter_mut().find(|p| p.client_id == cid) {
                        slot.access_token.clear();
                        slot.refresh_token.clear();
                        slot.expires_at = 0;
                        slot.sharing_enabled = false;
                    }
                });
                return Err(crate::ai::AiError::Unavailable(
                    "Your ChatGPT sign-in was disconnected or expired. Open Settings → AI models and click Continue with ChatGPT to sign in again.".into(),
                ));
            }
            Err(crate::ai::AiError::UpstreamError(format!(
                "OpenAI token refresh failed (HTTP {code}): {err_code}"
            )))
        }
        Err(e) => Err(crate::ai::AiError::UpstreamError(format!(
            "OpenAI token refresh network error: {}",
            ureq_error_message(e)
        ))),
    }
}

/// Fetches account-specific displayable models (`visibility == "list"`) from
/// `GET /v1/models` using the active ChatGPT OAuth token.
fn fetch_chatgpt_models(hub: &Hub) -> Result<Vec<Value>, String> {
    let token = ensure_valid_access_token(hub).map_err(|e| e.to_string())?;
    let base = api_base(hub);
    let url = format!("{base}/models");
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(15))
        .build();
    let resp = agent
        .get(&url)
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|e| format!("could not list ChatGPT models: {}", ureq_error_message(e)))?;
    let v: Value = resp
        .into_json()
        .map_err(|e| format!("invalid model list JSON: {e}"))?;

    let mut out = Vec::new();
    if let Some(arr) = v.get("models").and_then(Value::as_array) {
        for m in arr {
            if m.get("visibility").and_then(Value::as_str) != Some("list") {
                continue;
            }
            let Some(slug) = m.get("slug").and_then(Value::as_str) else {
                continue;
            };
            let display = m
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or(slug);
            out.push(json!({"id": slug, "display_name": display}));
        }
    } else if let Some(arr) = v.get("data").and_then(Value::as_array) {
        for m in arr {
            if let Some(id) = m.get("id").and_then(Value::as_str) {
                out.push(json!({"id": id, "display_name": id}));
            }
        }
    }
    Ok(out)
}

fn revoke_refresh_token(auth_base: &str, client_id: &str, refresh_token: &str) -> bool {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(10))
        .build();
    let oidc_url = format!("{auth_base}/.well-known/openid-configuration");
    let revoke_url = agent
        .get(&oidc_url)
        .call()
        .ok()
        .and_then(|r| r.into_json::<Value>().ok())
        .and_then(|v| {
            v.get("revocation_endpoint")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| format!("{auth_base}/oauth/revoke"));

    let form = form_encode(&[
        ("token", refresh_token),
        ("token_type_hint", "refresh_token"),
        ("client_id", client_id),
    ]);
    matches!(
        agent
            .post(&revoke_url)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_string(&form),
        Ok(r) if r.status() == 200
    )
}

fn ureq_error_message(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let detail = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| {
                    v.get("error_description")
                        .or_else(|| v.get("detail"))
                        .or_else(|| v.get("error").and_then(|e| e.get("message")))
                        .or_else(|| v.get("error"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_else(|| body.chars().take(200).collect());
            if detail.is_empty() {
                format!("HTTP {code}")
            } else {
                format!("HTTP {code}: {detail}")
            }
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

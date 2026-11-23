//! The steward, running: every six hours (and on demand) it looks for
//! duplicate records and proposes merges for an admin to approve. What it
//! proposes comes from `homestead_core::steward`'s rules. A model, if one
//! is set up, only words the proposal.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | Run now | `POST /v1/homestead:runSteward` | admins |
//! | Settings | `GET/PATCH /v1/homestead/steward-settings` | admins |
//!
//! Settings: `{"enabled": true, "model": {"where": "off" | "this-computer" |
//! "anthropic", "url": "...", "name": "...", "api_key": "..."}}`. `this-computer`
//! means an OpenAI-compatible server such as Ollama (default
//! `http://localhost:11434`). The model sees the two records' core fields,
//! never apps' notes, and only when `where` isn't `off`. The API key is
//! write-only.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use homestead_core::steward::{self, Duplicate};
use homestead_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Most merges proposed in one run, so a messy import doesn't flood the
/// proposals list.
const MAX_PER_RUN: usize = 20;
/// Pairs remembered so they're never proposed twice.
const MAX_SEEN: usize = 5000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub model: Model,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            enabled: true,
            model: Model::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Model {
    /// `off`, `this-computer` or `anthropic`.
    #[serde(rename = "where", default = "off")]
    pub place: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing)]
    pub api_key: String,
}

fn off() -> String {
    "off".into()
}

impl Default for Model {
    fn default() -> Self {
        Model {
            place: off(),
            url: String::new(),
            name: String::new(),
            api_key: String::new(),
        }
    }
}

pub fn settings(hub: &Hub) -> Result<Settings> {
    Ok(hub
        .store
        .setting("steward")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

/// Runs the steward every six hours, starting six hours after the hub does.
pub fn start(hub: Arc<Hub>) {
    let weak = Arc::downgrade(&hub);
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + EVERY, EVERY);
        loop {
            tick.tick().await;
            let Some(hub) = weak.upgrade() else { break };
            let _ = tokio::task::spawn_blocking(move || {
                if settings(&hub).is_ok_and(|s| s.enabled) {
                    if let Err(e) = run(&hub) {
                        eprintln!("steward: {e}");
                    }
                }
            })
            .await;
        }
    });
}

/// Looks for duplicates and proposes merges for ones it hasn't before.
pub fn run(hub: &Hub) -> Result<Value> {
    let dups = steward::find_duplicates(&hub.store, 200)?;
    let mut seen: Vec<String> = hub
        .store
        .setting("steward_seen")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut proposed = Vec::new();
    for d in &dups {
        if proposed.len() >= MAX_PER_RUN {
            break;
        }
        let key = d.key();
        if seen.contains(&key) {
            continue;
        }
        let changes = steward::merge_changes(&hub.store, d)?;
        let previews = hub.store.dry_run(&changes)?;
        let (title, mut summary) = steward::describe(&hub.store, d);
        if let Some(worded) = word(hub, d) {
            summary = format!("{worded}\n\n{summary}");
        }
        let p = hub.store.create_proposal(
            "record_changes",
            &title,
            &summary,
            "steward",
            &json!({"changes": changes}),
            &json!({"count": previews.len(), "changes": previews}),
        )?;
        proposed.push(p.path);
        seen.push(key);
    }
    if seen.len() > MAX_SEEN {
        let extra = seen.len() - MAX_SEEN;
        seen.drain(..extra);
    }
    hub.store.put_setting(
        "steward_seen",
        &serde_json::to_string(&seen).map_err(|e| Error::Internal(e.to_string()))?,
    )?;
    if !proposed.is_empty() {
        let n = proposed.len();
        crate::proposals::tell_admins(
            hub,
            &format!(
                "The steward found {n} possible duplicate{} to merge.",
                if n == 1 { "" } else { "s" }
            ),
        );
    }
    Ok(json!({"duplicates_found": dups.len(), "proposed": proposed}))
}

/// Asks the Homestead-wide AI service (`fast` tier) for one friendly sentence
/// about the merge. Best effort: any failure or AI-off state means the rules'
/// own wording is used.
fn word(hub: &Hub, d: &Duplicate) -> Option<String> {
    let prompt = format!(
        "Two records in a family's home database look like duplicates ({}). In one short, plain sentence for a non-technical parent, say what they are and why they look the same. No preamble.\n\nA: {}\nB: {}",
        d.reason,
        steward::redacted(&d.keep),
        steward::redacted(&d.drop)
    );
    crate::ai::generate_for_steward(hub, &prompt, 120)
}

/// `POST /v1/homestead:runSteward`.
pub async fn run_now(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let h = hub.clone();
    let out = tokio::task::spawn_blocking(move || run(&h))
        .await
        .map_err(|e| ApiError(Error::Internal(e.to_string())))??;
    ok_json(out)
}

pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    settings_json(&hub)
}

fn settings_json(hub: &Hub) -> ApiResult {
    let s = settings(hub)?;
    let has_ai_key = hub.store.ai_cloud_api_key()?.is_some();
    let mut v = serde_json::to_value(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    v["path"] = "homestead/steward-settings".into();
    v["model"]["api_key_set"] = (has_ai_key || !s.model.api_key.is_empty()).into();
    ok_json(v)
}

/// `PATCH /v1/homestead/steward-settings`. Leaving out `api_key` keeps it.
/// Any `model` update is synced into Homestead-wide `ai-settings` (`fast` tier)
/// and API keys are stored only in isolated secret storage (never in SQLite).
pub async fn set_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let mut s = settings(&hub)?;
    if let Some(e) = body.get("enabled").and_then(Value::as_bool) {
        s.enabled = e;
    }
    if let Some(m) = body.get("model") {
        let next: Model = serde_json::from_value(m.clone())
            .map_err(|e| ApiError(Error::invalid(format!("model: {e}"))))?;
        if !matches!(next.place.as_str(), "off" | "this-computer" | "anthropic") {
            return Err(ApiError(Error::invalid(
                "model.where must be off, this-computer or anthropic",
            )));
        }
        if next.place == "this-computer" && !next.url.is_empty() && !is_loopback_http_url(&next.url) {
            return Err(ApiError(Error::invalid(
                "a model on this computer has an address like http://localhost:11434",
            )));
        }
        let key_update = m.get("api_key").map(|v| v.as_str());
        let mut ai_cfg = hub.store.ai_settings()?;
        match next.place.as_str() {
            "off" => {
                ai_cfg.tiers.fast = homestead_core::TierAssignment::default();
                if ai_cfg.tiers.smart.provider == "off" && ai_cfg.tiers.vision.provider == "off" {
                    ai_cfg.mode = "off".into();
                }
                hub.store.set_ai_settings(&ai_cfg, None)?;
            }
            "this-computer" => {
                let url = if next.url.trim().is_empty() {
                    DEFAULT_OLLAMA_BASE.to_string()
                } else {
                    next.url.trim().trim_end_matches('/').to_string()
                };
                let name = if next.name.trim().is_empty() {
                    "llama3.2".to_string()
                } else {
                    next.name.trim().to_string()
                };
                ai_cfg.mode = if ai_cfg.mode == "cloud" || ai_cfg.mode == "hybrid" {
                    "hybrid".into()
                } else {
                    "local".into()
                };
                ai_cfg.local_provider = Some(homestead_core::LocalProviderConfig {
                    kind: "ollama".into(),
                    base_url: url,
                });
                ai_cfg.tiers.fast = homestead_core::TierAssignment {
                    provider: "local".into(),
                    model: name,
                };
                hub.store.set_ai_settings(&ai_cfg, None)?;
            }
            "anthropic" => {
                let name = if next.name.trim().is_empty() {
                    "claude-haiku-4-5".to_string()
                } else {
                    next.name.trim().to_string()
                };
                ai_cfg.mode = if ai_cfg.mode == "local" || ai_cfg.mode == "hybrid" {
                    "hybrid".into()
                } else {
                    "cloud".into()
                };
                ai_cfg.cloud_provider = Some(homestead_core::CloudProviderConfig {
                    kind: "anthropic".into(),
                    auth_mode: "api_key".into(),
                    base_url: ai_cfg
                        .cloud_provider
                        .as_ref()
                        .and_then(|c| c.base_url.clone()),
                    has_api_key: false,
                });
                ai_cfg.tiers.fast = homestead_core::TierAssignment {
                    provider: "cloud".into(),
                    model: name,
                };
                hub.store.set_ai_settings(&ai_cfg, key_update)?;
            }
            _ => {}
        }
        s.model = Model {
            api_key: String::new(),
            ..next
        };
    }
    let stored =
        serde_json::to_value(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    hub.store.put_setting("steward", &stored.to_string())?;
    hub.store.log_auth(
        &who.path(),
        "steward_settings.update",
        "homestead/steward-settings",
    )?;
    settings_json(&hub)
}

const DEFAULT_OLLAMA_BASE: &str = "http://127.0.0.1:11434";
const DEFAULT_LMSTUDIO_BASE: &str = "http://127.0.0.1:1234";
const MODEL_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedProvider {
    pub name: String,
    pub url: String,
    pub models: Vec<String>,
}

/// Validates that `raw` is a plain `http://` URL pointing strictly at loopback
/// (`127.0.0.1`, `localhost`, or `[::1]`, with an optional valid TCP port).
pub(crate) fn is_loopback_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if let Some(ipv6_rest) = authority.strip_prefix("[::1]") {
        if ipv6_rest.is_empty() {
            return true;
        }
        return ipv6_rest
            .strip_prefix(':')
            .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let host_ok = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    host_ok && port_ok
}

fn probe_ollama(base: &str) -> Option<DetectedProvider> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() || !is_loopback_http_url(base) {
        return None;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(MODEL_PROBE_TIMEOUT)
        .timeout(MODEL_PROBE_TIMEOUT)
        .build();
    let res: Value = agent
        .get(&format!("{base}/api/tags"))
        .call()
        .ok()?
        .into_json()
        .ok()?;
    let arr = res.get("models")?.as_array()?;
    let models: Vec<String> = arr
        .iter()
        .filter_map(|m| {
            m.get("name")
                .or_else(|| m.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect();
    Some(DetectedProvider {
        name: "Ollama".into(),
        url: base.to_string(),
        models,
    })
}

fn probe_lmstudio(base: &str) -> Option<DetectedProvider> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() || !is_loopback_http_url(base) {
        return None;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(MODEL_PROBE_TIMEOUT)
        .timeout(MODEL_PROBE_TIMEOUT)
        .build();
    let res: Value = agent
        .get(&format!("{base}/v1/models"))
        .call()
        .ok()?
        .into_json()
        .ok()?;
    let arr = res.get("data")?.as_array()?;
    let models: Vec<String> = arr
        .iter()
        .filter_map(|m| {
            m.get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .collect();
    Some(DetectedProvider {
        name: "LM Studio".into(),
        url: base.to_string(),
        models,
    })
}

/// `GET /v1/homestead/steward-models` (admins only).
///
/// Probes loopback-only Ollama and LM Studio servers with a 1.5s timeout and
/// never touches external networks. Base URLs can be overridden in tests via
/// SQLite `settings` keys `steward_ollama_base` and `steward_lmstudio_base`
/// (still strictly restricted to loopback URLs).
pub async fn list_models(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let ollama_base = match hub.store.setting("steward_ollama_base")? {
        Some(v) => v,
        None => DEFAULT_OLLAMA_BASE.to_string(),
    };
    let lmstudio_base = match hub.store.setting("steward_lmstudio_base")? {
        Some(v) => v,
        None => DEFAULT_LMSTUDIO_BASE.to_string(),
    };

    let ollama_task = tokio::task::spawn_blocking(move || probe_ollama(&ollama_base));
    let lmstudio_task = tokio::task::spawn_blocking(move || probe_lmstudio(&lmstudio_base));

    let (ollama_res, lmstudio_res) = tokio::join!(ollama_task, lmstudio_task);
    let mut providers = Vec::new();
    if let Ok(Some(p)) = ollama_res {
        providers.push(p);
    }
    if let Ok(Some(p)) = lmstudio_res {
        providers.push(p);
    }
    ok_json(json!({ "providers": providers }))
}

#[cfg(test)]
mod tests {
    use super::is_loopback_http_url;

    #[test]
    fn loopback_http_url_validation() {
        for good in [
            "http://127.0.0.1:11434",
            "http://127.0.0.1:1234/",
            "http://localhost:11434",
            "http://localhost",
            "http://[::1]:11434",
            "http://[::1]",
        ] {
            assert!(is_loopback_http_url(good), "expected loopback: {good}");
        }
        for bad in [
            "",
            "https://127.0.0.1:11434",
            "http://localhost.evil.com:11434",
            "http://127.0.0.1@evil.com:11434",
            "http://192.168.1.10:11434",
            "http://example.com:11434",
            "http://127.0.0.1:99999",
            "http://[::1]:bad",
        ] {
            assert!(!is_loopback_http_url(bad), "expected rejection: {bad}");
        }
    }
}



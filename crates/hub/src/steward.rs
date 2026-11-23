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
    let cfg = settings(hub)?;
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
        if let Some(worded) = word(&cfg.model, d) {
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

/// Asks the model for one friendly sentence about the merge. Best effort:
/// any failure means the rules' own wording is used.
fn word(model: &Model, d: &Duplicate) -> Option<String> {
    if model.place == "off" {
        return None;
    }
    let prompt = format!(
        "Two records in a family's home database look like duplicates ({}). In one short, plain sentence for a non-technical parent, say what they are and why they look the same. No preamble.\n\nA: {}\nB: {}",
        d.reason,
        steward::redacted(&d.keep),
        steward::redacted(&d.drop)
    );
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .build();
    let text = match model.place.as_str() {
        "this-computer" => {
            let url = if model.url.is_empty() {
                "http://localhost:11434"
            } else {
                model.url.trim_end_matches('/')
            };
            let name = if model.name.is_empty() {
                "llama3.2"
            } else {
                &model.name
            };
            let res: Value = agent
                .post(&format!("{url}/v1/chat/completions"))
                .send_json(json!({"model": name, "messages": [{"role": "user", "content": prompt}], "max_tokens": 120}))
                .ok()?
                .into_json()
                .ok()?;
            res["choices"][0]["message"]["content"]
                .as_str()?
                .to_string()
        }
        "anthropic" => {
            if model.api_key.is_empty() {
                return None;
            }
            let name = if model.name.is_empty() {
                "claude-haiku-5-5"
            } else {
                &model.name
            };
            let res: Value = agent
                .post("https://api.anthropic.com/v1/messages")
                .set("x-api-key", &model.api_key)
                .set("anthropic-version", "2023-06-01")
                .send_json(json!({"model": name, "max_tokens": 120, "messages": [{"role": "user", "content": prompt}]}))
                .ok()?
                .into_json()
                .ok()?;
            res["content"][0]["text"].as_str()?.to_string()
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty() && text.len() < 600).then(|| text.to_string())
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
    let mut v = serde_json::to_value(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    v["path"] = "homestead/steward-settings".into();
    v["model"]["api_key_set"] = (!s.model.api_key.is_empty()).into();
    ok_json(v)
}

/// `PATCH /v1/homestead/steward-settings`. Leaving out `api_key` keeps it.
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
        let old_key = s.model.api_key.clone();
        let mut next: Model = serde_json::from_value(m.clone())
            .map_err(|e| ApiError(Error::invalid(format!("model: {e}"))))?;
        if !matches!(next.place.as_str(), "off" | "this-computer" | "anthropic") {
            return Err(ApiError(Error::invalid(
                "model.where must be off, this-computer or anthropic",
            )));
        }
        if next.place == "this-computer" && !next.url.is_empty() {
            let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"];
            if !local.iter().any(|p| next.url.starts_with(p)) {
                return Err(ApiError(Error::invalid(
                    "a model on this computer has an address like http://localhost:11434",
                )));
            }
        }
        if m.get("api_key").is_none() {
            next.api_key = old_key;
        }
        s.model = next;
    }
    let mut stored =
        serde_json::to_value(&s).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    stored["model"]["api_key"] = s.model.api_key.clone().into();
    hub.store.put_setting("steward", &stored.to_string())?;
    hub.store.log_auth(
        &who.path(),
        "steward_settings.update",
        "homestead/steward-settings",
    )?;
    settings_json(&hub)
}

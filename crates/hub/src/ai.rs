//! Homestead-wide AI Service (`AiService`), provider adapters (Ollama / LM
//! Studio / OpenAI-compatible, Anthropic Messages, OpenAI / Gemini),
//! deterministic sandbox stubs, and admin HTTP endpoints.
//!
//! | What | Route | Who |
//! | --- | --- | --- |
//! | AI settings | `GET/PATCH /v1/homestead/ai-settings` | admins |
//! | Local model discovery | `GET /v1/homestead/ai-models` | admins |
//! | Health test | `POST /v1/homestead/ai-settings:test` | admins |
//! | Per-app policy & usage | `GET/PATCH /v1/apps/{id}/ai-policy` | admins |

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use homestead_core::ai::{
    utc_today, AiSettings, CloudProviderConfig, LocalProviderConfig, TierAssignment,
};
use homestead_core::{Access, Error, Principal, Store};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::auth::Auth;
use crate::{ok_json, ApiError, ApiResult, AppState, Hub};

pub const MAX_BLOBS_PER_REQUEST: usize = 4;
pub const MAX_AI_BLOB_BYTES: usize = 10 * 1024 * 1024;
pub const ALLOWED_AI_MIMES: &[&str] = &[
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/gif",
    "application/pdf",
];

const DEFAULT_OLLAMA_BASE: &str = "http://127.0.0.1:11434";
const DEFAULT_LMSTUDIO_BASE: &str = "http://127.0.0.1:1234";
const DEFAULT_ANTHROPIC_BASE: &str = "https://api.anthropic.com";
const DEFAULT_OPENAI_BASE: &str = "https://api.openai.com/v1";
const DEFAULT_GEMINI_BASE: &str = "https://generativelanguage.googleapis.com/v1beta/openai";
const MODEL_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiRequest {
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub system: Option<String>,
    /// `"fast" | "smart" | "vision"`. Defaults to `"vision"` when `blobs` is
    /// non-empty, otherwise `"fast"`.
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub schema: Option<Value>,
    #[serde(default)]
    pub blobs: Vec<String>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct AiUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AiResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    pub tier: String,
    /// `"local" | "cloud" | "sandbox_stub"`
    pub provider_kind: String,
    pub usage: AiUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiTiersCapabilities {
    pub fast: bool,
    pub smart: bool,
    pub vision: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiCapabilities {
    pub available: bool,
    pub tiers: AiTiersCapabilities,
    pub local_only: bool,
    pub remaining_today: u32,
}

#[derive(Debug)]
pub enum AiError {
    PermissionDenied(String),
    LocalOnlyBlocked(String),
    Unavailable(String),
    QuotaExceeded(String),
    PerRunCapExceeded(String),
    InvalidRequest(String),
    UpstreamError(String),
    Internal(String),
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AiError::PermissionDenied(s)
            | AiError::LocalOnlyBlocked(s)
            | AiError::Unavailable(s)
            | AiError::QuotaExceeded(s)
            | AiError::PerRunCapExceeded(s)
            | AiError::InvalidRequest(s)
            | AiError::UpstreamError(s)
            | AiError::Internal(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for AiError {}

impl AiError {
    pub fn code(&self) -> &'static str {
        match self {
            AiError::PermissionDenied(_) => "permission_denied",
            AiError::LocalOnlyBlocked(_) => "local_only_required",
            AiError::Unavailable(_) => "unavailable",
            AiError::QuotaExceeded(_) => "quota_exceeded",
            AiError::PerRunCapExceeded(_) => "per_run_limit",
            AiError::InvalidRequest(_) => "invalid_argument",
            AiError::UpstreamError(_) => "provider_error",
            AiError::Internal(_) => "internal_error",
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            AiError::PermissionDenied(_) | AiError::LocalOnlyBlocked(_) => StatusCode::FORBIDDEN,
            AiError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            AiError::QuotaExceeded(_) | AiError::PerRunCapExceeded(_) => {
                StatusCode::TOO_MANY_REQUESTS
            }
            AiError::InvalidRequest(_) => StatusCode::BAD_REQUEST,
            AiError::UpstreamError(_) => StatusCode::BAD_GATEWAY,
            AiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            AiError::PermissionDenied(_) => "Permission denied",
            AiError::LocalOnlyBlocked(_) => "Local-only AI policy",
            AiError::Unavailable(_) => "AI unavailable",
            AiError::QuotaExceeded(_) => "AI quota exceeded",
            AiError::PerRunCapExceeded(_) => "AI per-run limit reached",
            AiError::InvalidRequest(_) => "Invalid argument",
            AiError::UpstreamError(_) => "AI provider error",
            AiError::Internal(_) => "Internal error",
        }
    }
}

impl From<Error> for AiError {
    fn from(e: Error) -> Self {
        match e {
            Error::InvalidArgument(m) => AiError::InvalidRequest(m),
            Error::PermissionDenied(m) => AiError::PermissionDenied(m),
            Error::ResourceExhausted(m) => AiError::QuotaExceeded(m),
            Error::NotFound(m) => AiError::InvalidRequest(m),
            other => AiError::Internal(other.to_string()),
        }
    }
}

impl IntoResponse for AiError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let detail = match &self {
            AiError::Internal(e) => {
                eprintln!("ai internal error: {e}");
                "something went wrong in your Homestead".to_string()
            }
            other => other.to_string(),
        };
        let body = json!({
            "type": "about:blank",
            "title": self.title(),
            "status": status.as_u16(),
            "code": self.code(),
            "detail": detail,
        });
        let mut res = (status, Json(body)).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        res
    }
}

/// Execution context for a single `AiService` invocation.
pub struct AiContext<'a> {
    pub principal: &'a Principal,
    /// Optional actor label for audit logs (e.g. `"steward"`). Defaults to `principal.path()`.
    pub actor_override: Option<&'a str>,
    /// Enforce per-app `local_only` policy and daily quotas (true for apps; false for direct admin / Steward calls).
    pub enforce_app_policy: bool,
    /// Deterministic offline stub mode (`provider_kind: "sandbox_stub"`).
    pub sandbox_stub: bool,
    /// Optional override for provider HTTP timeout.
    pub timeout: Option<Duration>,
}

impl<'a> AiContext<'a> {
    pub fn for_principal(principal: &'a Principal, sandbox_stub: bool) -> Self {
        let enforce_app_policy = matches!(principal, Principal::App { .. });
        Self {
            principal,
            actor_override: None,
            enforce_app_policy,
            sandbox_stub,
            timeout: None,
        }
    }

    pub fn actor(&self) -> String {
        self.actor_override
            .map(str::to_string)
            .unwrap_or_else(|| self.principal.path())
    }

    pub fn app_id(&self) -> Option<&str> {
        match self.principal {
            Principal::App { id, .. } => Some(id.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoadedBlob {
    pub content_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
enum ResolvedTarget {
    Local {
        base_url: String,
        model: String,
    },
    Cloud {
        kind: String,
        base_url: String,
        api_key: String,
        model: String,
    },
}

impl ResolvedTarget {
    fn provider_kind(&self) -> &'static str {
        match self {
            ResolvedTarget::Local { .. } => "local",
            ResolvedTarget::Cloud { .. } => "cloud",
        }
    }

    fn model(&self) -> &str {
        match self {
            ResolvedTarget::Local { model, .. } | ResolvedTarget::Cloud { model, .. } => model,
        }
    }
}

fn default_timeout(provider_kind: &str, tier: &str) -> Duration {
    if provider_kind == "local" && matches!(tier, "vision" | "smart") {
        Duration::from_secs(45)
    } else {
        Duration::from_secs(20)
    }
}

fn resolve_tier_target(
    settings: &AiSettings,
    cloud_api_key: Option<&str>,
    tier: &str,
) -> std::result::Result<ResolvedTarget, AiError> {
    if settings.mode == "off" {
        return Err(AiError::Unavailable(
            "AI is currently turned off on your Homestead".into(),
        ));
    }
    let Some(assignment) = settings.tier(tier) else {
        return Err(AiError::InvalidRequest(format!("unknown AI tier \"{tier}\"")));
    };
    if assignment.provider == "off" || assignment.model.trim().is_empty() {
        return Err(AiError::Unavailable(format!(
            "AI tier \"{tier}\" is not configured on your Homestead"
        )));
    }
    match assignment.provider.as_str() {
        "local" => {
            if !matches!(settings.mode.as_str(), "local" | "hybrid") {
                return Err(AiError::Unavailable(format!(
                    "AI tier \"{tier}\" uses a local model, but AI mode is \"{}\"",
                    settings.mode
                )));
            }
            let local = settings.local_provider.as_ref().ok_or_else(|| {
                AiError::Unavailable("local AI provider is not configured".into())
            })?;
            if !homestead_core::ai::is_local_or_lan_url(&local.base_url) {
                return Err(AiError::Unavailable(
                    "local AI provider URL is not a valid local or LAN address".into(),
                ));
            }
            Ok(ResolvedTarget::Local {
                base_url: local.base_url.trim_end_matches('/').to_string(),
                model: assignment.model.trim().to_string(),
            })
        }
        "cloud" => {
            if !matches!(settings.mode.as_str(), "cloud" | "hybrid") {
                return Err(AiError::Unavailable(format!(
                    "AI tier \"{tier}\" uses a cloud model, but AI mode is \"{}\"",
                    settings.mode
                )));
            }
            let cloud = settings.cloud_provider.as_ref().ok_or_else(|| {
                AiError::Unavailable("cloud AI provider is not configured".into())
            })?;
            let api_key = cloud_api_key
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    AiError::Unavailable("cloud AI API key is not configured".into())
                })?;
            let base_url = match cloud
                .base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(u) => u.trim_end_matches('/').to_string(),
                None => match cloud.kind.as_str() {
                    "anthropic" => DEFAULT_ANTHROPIC_BASE.to_string(),
                    "openai" => DEFAULT_OPENAI_BASE.to_string(),
                    "gemini" => DEFAULT_GEMINI_BASE.to_string(),
                    _ => {
                        return Err(AiError::Unavailable(
                            "cloud AI provider base_url is not configured".into(),
                        ))
                    }
                },
            };
            Ok(ResolvedTarget::Cloud {
                kind: cloud.kind.clone(),
                base_url,
                api_key: api_key.to_string(),
                model: assignment.model.trim().to_string(),
            })
        }
        other => Err(AiError::Unavailable(format!(
            "unsupported AI provider \"{other}\" for tier \"{tier}\""
        ))),
    }
}

/// Validates a caller-supplied JSON Schema subset definition.
pub fn validate_schema_definition(schema: &Value) -> std::result::Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Err("schema must be a JSON object".into());
    };
    if let Some(t) = obj.get("type") {
        let Some(ts) = t.as_str() else {
            return Err("schema.type must be a string".into());
        };
        if !matches!(
            ts,
            "object" | "array" | "string" | "number" | "integer" | "boolean"
        ) {
            return Err(format!("unsupported schema.type \"{ts}\""));
        }
    }
    if let Some(en) = obj.get("enum") {
        let Some(arr) = en.as_array() else {
            return Err("schema.enum must be an array".into());
        };
        if arr.is_empty() {
            return Err("schema.enum must not be empty".into());
        }
    }
    if let Some(req) = obj.get("required") {
        let Some(arr) = req.as_array() else {
            return Err("schema.required must be an array of strings".into());
        };
        if !arr.iter().all(Value::is_string) {
            return Err("schema.required entries must be strings".into());
        }
    }
    if let Some(props) = obj.get("properties") {
        let Some(map) = props.as_object() else {
            return Err("schema.properties must be an object".into());
        };
        for (k, v) in map {
            validate_schema_definition(v)
                .map_err(|e| format!("schema.properties.{k}: {e}"))?;
        }
    }
    if let Some(items) = obj.get("items") {
        validate_schema_definition(items).map_err(|e| format!("schema.items: {e}"))?;
    }
    Ok(())
}

/// Validates a parsed JSON value against the Homestead JSON Schema subset
/// (`object`, `array`, `string`, `number`, `integer`, `boolean`, `enum`,
/// `required`, `properties`, `items`).
pub fn validate_json_against_schema(
    value: &Value,
    schema: &Value,
    path: &str,
) -> std::result::Result<(), String> {
    let Some(obj) = schema.as_object() else {
        return Err(format!("{path}: invalid schema object"));
    };
    if let Some(en) = obj.get("enum").and_then(Value::as_array) {
        if !en.iter().any(|allowed| allowed == value) {
            return Err(format!(
                "{path}: value {value} is not one of allowed enum values {}",
                Value::Array(en.clone())
            ));
        }
    }
    if let Some(kind) = obj.get("type").and_then(Value::as_str) {
        match kind {
            "object" => {
                if !value.is_object() {
                    return Err(format!("{path}: expected object"));
                }
            }
            "array" => {
                if !value.is_array() {
                    return Err(format!("{path}: expected array"));
                }
            }
            "string" => {
                if !value.is_string() {
                    return Err(format!("{path}: expected string"));
                }
            }
            "boolean" => {
                if !value.is_boolean() {
                    return Err(format!("{path}: expected boolean"));
                }
            }
            "number" => {
                if !value.is_number() {
                    return Err(format!("{path}: expected number"));
                }
            }
            "integer" => {
                let is_int = value.as_i64().is_some()
                    || value.as_u64().is_some()
                    || value
                        .as_f64()
                        .is_some_and(|f| f.is_finite() && f.fract() == 0.0);
                if !is_int {
                    return Err(format!("{path}: expected integer"));
                }
            }
            other => return Err(format!("{path}: unsupported schema type \"{other}\"")),
        }
    }
    if let Some(map) = value.as_object() {
        if let Some(req) = obj.get("required").and_then(Value::as_array) {
            for field in req.iter().filter_map(Value::as_str) {
                if !map.contains_key(field) || map.get(field).is_some_and(Value::is_null) {
                    return Err(format!("{path}: missing required field \"{field}\""));
                }
            }
        }
        if let Some(props) = obj.get("properties").and_then(Value::as_object) {
            for (k, prop_schema) in props {
                if let Some(val) = map.get(k) {
                    if !val.is_null() {
                        let child_path = if path == "$" {
                            format!("$.{k}")
                        } else {
                            format!("{path}.{k}")
                        };
                        validate_json_against_schema(val, prop_schema, &child_path)?;
                    }
                }
            }
        }
    }
    if let Some(arr) = value.as_array() {
        if let Some(items_schema) = obj.get("items") {
            for (i, item) in arr.iter().enumerate() {
                validate_json_against_schema(item, items_schema, &format!("{path}[{i}]"))?;
            }
        }
    }
    Ok(())
}

/// Strips optional markdown code fences (```` ```json ... ``` ````) around JSON.
pub fn strip_code_fences(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(after_open) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let Some(newline_idx) = after_open.find('\n') else {
        return trimmed;
    };
    let body = &after_open[newline_idx + 1..];
    if let Some(stripped) = body.trim_end().strip_suffix("```") {
        stripped.trim()
    } else {
        trimmed
    }
}

fn parse_and_validate_structured(
    raw: &str,
    schema: &Value,
) -> std::result::Result<Value, String> {
    let cleaned = strip_code_fences(raw);
    let parsed: Value = serde_json::from_str(cleaned)
        .map_err(|e| format!("response is not valid JSON: {e}"))?;
    validate_json_against_schema(&parsed, schema, "$")?;
    Ok(parsed)
}

/// Deterministic, offline, schema-conforming stub value generator for sandboxes.
pub fn generate_stub_value(schema: &Value, field_name: &str) -> Value {
    let Some(obj) = schema.as_object() else {
        return Value::String(if field_name.is_empty() {
            "sample".into()
        } else {
            format!("sample_{field_name}")
        });
    };
    if let Some(en) = obj.get("enum").and_then(Value::as_array) {
        if let Some(first) = en.first() {
            return first.clone();
        }
    }
    let inferred_type = obj.get("type").and_then(Value::as_str).or_else(|| {
        if obj.contains_key("properties") {
            Some("object")
        } else if obj.contains_key("items") {
            Some("array")
        } else {
            Some("string")
        }
    });
    match inferred_type {
        Some("string") => Value::String(if field_name.is_empty() {
            "sample".into()
        } else {
            format!("sample_{field_name}")
        }),
        Some("integer") | Some("number") => json!(0),
        Some("boolean") => Value::Bool(false),
        Some("array") => {
            let item_schema = obj.get("items").unwrap_or(&Value::Null);
            let item_name = if field_name.is_empty() {
                "item"
            } else {
                field_name
            };
            Value::Array(vec![generate_stub_value(item_schema, item_name)])
        }
        Some("object") => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            if let Some(props) = obj.get("properties").and_then(Value::as_object) {
                for (k, prop_schema) in props {
                    sorted.insert(k.clone(), generate_stub_value(prop_schema, k));
                }
            }
            if let Some(req) = obj.get("required").and_then(Value::as_array) {
                for key in req.iter().filter_map(Value::as_str) {
                    sorted
                        .entry(key.to_string())
                        .or_insert_with(|| Value::String(format!("sample_{key}")));
                }
            }
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        _ => Value::String("sample".into()),
    }
}

/// Builds a deterministic sandbox stub response (zero network I/O).
pub fn generate_stub_response(req: &AiRequest, tier: &str) -> AiResponse {
    if let Some(schema) = &req.schema {
        let data = generate_stub_value(schema, "value");
        let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".into());
        AiResponse {
            text: Some(text),
            data: Some(data),
            tier: tier.to_string(),
            provider_kind: "sandbox_stub".to_string(),
            usage: AiUsage::default(),
        }
    } else {
        AiResponse {
            text: Some(format!("Sandbox stub response for tier {tier}")),
            data: None,
            tier: tier.to_string(),
            provider_kind: "sandbox_stub".to_string(),
            usage: AiUsage::default(),
        }
    }
}

fn schema_system_instruction(base_system: Option<&str>, schema: Option<&Value>) -> Option<String> {
    match (base_system.map(str::trim).filter(|s| !s.is_empty()), schema) {
        (None, None) => None,
        (Some(sys), None) => Some(sys.to_string()),
        (sys_opt, Some(sch)) => {
            let instruction = format!(
                "Respond ONLY with valid JSON conforming strictly to this JSON Schema (no prose, no markdown fences): {}",
                sch
            );
            Some(match sys_opt {
                Some(sys) => format!("{sys}\n\n{instruction}"),
                None => instruction,
            })
        }
    }
}

fn openai_chat_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") || base.ends_with("/openai") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

fn anthropic_messages_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

fn build_openai_messages(
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    repair: Option<(&str, &str)>,
) -> Vec<Value> {
    let mut messages = Vec::new();
    if let Some(sys) = system {
        messages.push(json!({ "role": "system", "content": sys }));
    }
    if blobs.is_empty() {
        messages.push(json!({ "role": "user", "content": prompt }));
    } else {
        let mut parts = Vec::new();
        if !prompt.is_empty() {
            parts.push(json!({ "type": "text", "text": prompt }));
        }
        for blob in blobs {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&blob.bytes);
            let data_url = format!("data:{};base64,{encoded}", blob.content_type);
            if blob.content_type == "application/pdf" {
                parts.push(json!({
                    "type": "file",
                    "file": { "file_data": data_url }
                }));
            } else {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": data_url }
                }));
            }
        }
        messages.push(json!({ "role": "user", "content": parts }));
    }
    if let Some((bad_reply, err_msg)) = repair {
        messages.push(json!({ "role": "assistant", "content": bad_reply }));
        messages.push(json!({
            "role": "user",
            "content": format!(
                "Your previous response failed JSON schema validation: {err_msg}. Return ONLY valid JSON that satisfies the schema, with no extra text or markdown."
            )
        }));
    }
    messages
}

#[allow(clippy::too_many_arguments)]
fn call_openai_compat(
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    want_json: bool,
    max_tokens: Option<u32>,
    repair: Option<(&str, &str)>,
    timeout: Duration,
) -> std::result::Result<(String, AiUsage), AiError> {
    let url = openai_chat_url(base_url);
    let messages = build_openai_messages(system, prompt, blobs, repair);
    let mut payload = json!({
        "model": model,
        "messages": messages,
    });
    if want_json {
        payload["response_format"] = json!({ "type": "json_object" });
    }
    if let Some(mt) = max_tokens {
        payload["max_tokens"] = json!(mt);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(timeout)
        .build();
    let mut req = agent.post(&url).set("content-type", "application/json");
    if let Some(key) = api_key {
        req = req.set("authorization", &format!("Bearer {key}"));
    }
    let resp = req
        .send_json(payload)
        .map_err(|e| AiError::UpstreamError(sanitize_ureq_error(e, api_key)))?;
    let val: Value = resp
        .into_json()
        .map_err(|e| AiError::UpstreamError(format!("invalid JSON from AI provider: {e}")))?;
    let text = val["choices"][0]["message"]["content"]
        .as_str()
        .or_else(|| val["message"]["content"].as_str())
        .ok_or_else(|| AiError::UpstreamError("AI provider returned no text content".into()))?
        .to_string();
    let usage = AiUsage {
        input_tokens: val["usage"]["prompt_tokens"]
            .as_u64()
            .or_else(|| val["usage"]["input_tokens"].as_u64())
            .unwrap_or(0),
        output_tokens: val["usage"]["completion_tokens"]
            .as_u64()
            .or_else(|| val["usage"]["output_tokens"].as_u64())
            .unwrap_or(0),
    };
    Ok((text, usage))
}

#[allow(clippy::too_many_arguments)]
fn stream_openai_compat(
    base_url: &str,
    api_key: Option<&str>,
    model: &str,
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    want_json: bool,
    max_tokens: Option<u32>,
    timeout: Duration,
    on_delta: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> std::result::Result<(String, AiUsage), AiError> {
    let url = openai_chat_url(base_url);
    let messages = build_openai_messages(system, prompt, blobs, None);
    let mut payload = json!({
        "model": model,
        "messages": messages,
        "stream": true,
    });
    if want_json {
        payload["response_format"] = json!({ "type": "json_object" });
    }
    if let Some(mt) = max_tokens {
        payload["max_tokens"] = json!(mt);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(timeout)
        .build();
    let mut req = agent
        .post(&url)
        .set("content-type", "application/json")
        .set("accept", "text/event-stream");
    if let Some(key) = api_key {
        req = req.set("authorization", &format!("Bearer {key}"));
    }
    let resp = req
        .send_json(payload)
        .map_err(|e| AiError::UpstreamError(sanitize_ureq_error(e, api_key)))?;
    let mut reader = BufReader::new(resp.into_reader());
    let mut line = String::new();
    let mut full = String::new();
    let mut usage = AiUsage::default();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| AiError::UpstreamError(format!("AI stream read failed: {e}")))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            break;
        }
        if let Ok(v) = serde_json::from_str::<Value>(data) {
            if let Some(u) = v.get("usage").and_then(Value::as_object) {
                if let Some(i) = u
                    .get("prompt_tokens")
                    .or_else(|| u.get("input_tokens"))
                    .and_then(Value::as_u64)
                {
                    usage.input_tokens = i;
                }
                if let Some(o) = u
                    .get("completion_tokens")
                    .or_else(|| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                {
                    usage.output_tokens = o;
                }
            }
            if let Some(piece) = v["choices"][0]["delta"]["content"].as_str() {
                if !piece.is_empty() {
                    full.push_str(piece);
                    if on_delta(piece).is_break() {
                        break;
                    }
                }
            }
        }
    }
    Ok((full, usage))
}

fn build_anthropic_messages(
    prompt: &str,
    blobs: &[LoadedBlob],
    repair: Option<(&str, &str)>,
) -> Vec<Value> {
    let mut content = Vec::new();
    for blob in blobs {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&blob.bytes);
        if blob.content_type == "application/pdf" {
            content.push(json!({
                "type": "document",
                "source": {
                    "type": "base64",
                    "media_type": "application/pdf",
                    "data": encoded
                }
            }));
        } else {
            content.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": blob.content_type,
                    "data": encoded
                }
            }));
        }
    }
    if !prompt.is_empty() || content.is_empty() {
        content.push(json!({ "type": "text", "text": prompt }));
    }
    let mut messages = vec![json!({ "role": "user", "content": content })];
    if let Some((bad_reply, err_msg)) = repair {
        messages.push(json!({ "role": "assistant", "content": bad_reply }));
        messages.push(json!({
            "role": "user",
            "content": format!(
                "Your previous response failed JSON schema validation: {err_msg}. Return ONLY valid JSON that satisfies the schema, with no extra text or markdown."
            )
        }));
    }
    messages
}

#[allow(clippy::too_many_arguments)]
fn call_anthropic(
    base_url: &str,
    api_key: &str,
    model: &str,
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    max_tokens: Option<u32>,
    repair: Option<(&str, &str)>,
    timeout: Duration,
) -> std::result::Result<(String, AiUsage), AiError> {
    let url = anthropic_messages_url(base_url);
    let messages = build_anthropic_messages(prompt, blobs, repair);
    let mut payload = json!({
        "model": model,
        "max_tokens": max_tokens.unwrap_or(1024),
        "messages": messages,
    });
    if let Some(sys) = system {
        payload["system"] = json!(sys);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(timeout)
        .build();
    let resp = agent
        .post(&url)
        .set("content-type", "application/json")
        .set("x-api-key", api_key)
        .set("anthropic-version", "2023-06-01")
        .send_json(payload)
        .map_err(|e| AiError::UpstreamError(sanitize_ureq_error(e, Some(api_key))))?;
    let val: Value = resp
        .into_json()
        .map_err(|e| AiError::UpstreamError(format!("invalid JSON from Anthropic: {e}")))?;
    let mut text = String::new();
    if let Some(blocks) = val.get("content").and_then(Value::as_array) {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    text.push_str(t);
                }
            }
        }
    }
    if text.is_empty() {
        return Err(AiError::UpstreamError(
            "Anthropic returned no text content".into(),
        ));
    }
    let usage = AiUsage {
        input_tokens: val["usage"]["input_tokens"].as_u64().unwrap_or(0),
        output_tokens: val["usage"]["output_tokens"].as_u64().unwrap_or(0),
    };
    Ok((text, usage))
}

#[allow(clippy::too_many_arguments)]
fn stream_anthropic(
    base_url: &str,
    api_key: &str,
    model: &str,
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    max_tokens: Option<u32>,
    timeout: Duration,
    on_delta: &mut dyn FnMut(&str) -> ControlFlow<()>,
) -> std::result::Result<(String, AiUsage), AiError> {
    let url = anthropic_messages_url(base_url);
    let messages = build_anthropic_messages(prompt, blobs, None);
    let mut payload = json!({
        "model": model,
        "max_tokens": max_tokens.unwrap_or(1024),
        "messages": messages,
        "stream": true,
    });
    if let Some(sys) = system {
        payload["system"] = json!(sys);
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(5))
        .timeout(timeout)
        .build();
    let resp = agent
        .post(&url)
        .set("content-type", "application/json")
        .set("accept", "text/event-stream")
        .set("x-api-key", api_key)
        .set("anthropic-version", "2023-06-01")
        .send_json(payload)
        .map_err(|e| AiError::UpstreamError(sanitize_ureq_error(e, Some(api_key))))?;
    let mut reader = BufReader::new(resp.into_reader());
    let mut line = String::new();
    let mut full = String::new();
    let mut usage = AiUsage::default();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| AiError::UpstreamError(format!("Anthropic stream read failed: {e}")))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        let Some(data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                if let Some(i) = v["message"]["usage"]["input_tokens"].as_u64() {
                    usage.input_tokens = i;
                }
            }
            Some("content_block_delta") => {
                if let Some(piece) = v["delta"]["text"].as_str() {
                    if !piece.is_empty() {
                        full.push_str(piece);
                        if on_delta(piece).is_break() {
                            break;
                        }
                    }
                }
            }
            Some("message_delta") => {
                if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                    usage.output_tokens = o;
                }
            }
            Some("message_stop") => break,
            Some("error") => {
                let msg = v["error"]["message"]
                    .as_str()
                    .unwrap_or("upstream provider stream error");
                return Err(AiError::UpstreamError(msg.to_string()));
            }
            _ => {}
        }
    }
    Ok((full, usage))
}

fn sanitize_ureq_error(err: ureq::Error, api_key: Option<&str>) -> String {
    let mut msg = match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let snippet: String = body.chars().take(240).collect();
            format!("AI provider returned HTTP {code}: {snippet}")
        }
        ureq::Error::Transport(t) => format!("AI provider request failed: {t}"),
    };
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        msg = msg.replace(key, "[redacted]");
    }
    msg
}

#[allow(clippy::too_many_arguments)]
fn dispatch_once(
    target: &ResolvedTarget,
    system: Option<&str>,
    prompt: &str,
    blobs: &[LoadedBlob],
    want_json: bool,
    max_tokens: Option<u32>,
    repair: Option<(&str, &str)>,
    timeout: Duration,
) -> std::result::Result<(String, AiUsage), AiError> {
    match target {
        ResolvedTarget::Local { base_url, model } => call_openai_compat(
            base_url, None, model, system, prompt, blobs, want_json, max_tokens, repair, timeout,
        ),
        ResolvedTarget::Cloud {
            kind,
            base_url,
            api_key,
            model,
        } => {
            if kind == "anthropic" {
                call_anthropic(
                    base_url, api_key, model, system, prompt, blobs, max_tokens, repair, timeout,
                )
            } else {
                call_openai_compat(
                    base_url,
                    Some(api_key),
                    model,
                    system,
                    prompt,
                    blobs,
                    want_json,
                    max_tokens,
                    repair,
                    timeout,
                )
            }
        }
    }
}

/// Validates and loads all `blobs/{id}` references directly from `Store`
/// (checking ownership visibility, max count, max 10 MB size, and MIME allowlist).
fn load_and_validate_blobs(
    store: &Store,
    principal: &Principal,
    blob_paths: &[String],
) -> std::result::Result<Vec<LoadedBlob>, AiError> {
    if blob_paths.len() > MAX_BLOBS_PER_REQUEST {
        return Err(AiError::InvalidRequest(format!(
            "at most {MAX_BLOBS_PER_REQUEST} blobs may be attached to one AI request"
        )));
    }
    let mut loaded = Vec::with_capacity(blob_paths.len());
    for raw_path in blob_paths {
        let Some(blob_id) = raw_path.strip_prefix("blobs/") else {
            return Err(AiError::InvalidRequest(format!(
                "blob reference \"{raw_path}\" must look like blobs/<id>"
            )));
        };
        if blob_id.is_empty() || blob_id.contains('/') {
            return Err(AiError::InvalidRequest(format!(
                "blob reference \"{raw_path}\" must look like blobs/<id>"
            )));
        }
        let (blob, bytes) = store
            .read_blob(blob_id)
            .map_err(|_| AiError::InvalidRequest(format!("blob \"{raw_path}\" not found")))?;
        if !principal.can_see_owner(&blob.owner) {
            return Err(AiError::PermissionDenied(format!(
                "{} cannot access blob \"{raw_path}\"",
                principal.path()
            )));
        }
        if bytes.len() > MAX_AI_BLOB_BYTES {
            return Err(AiError::InvalidRequest(format!(
                "blob \"{raw_path}\" exceeds the 10 MB AI attachment limit"
            )));
        }
        if !ALLOWED_AI_MIMES.contains(&blob.content_type.as_str()) {
            return Err(AiError::InvalidRequest(format!(
                "blob \"{raw_path}\" has unsupported content_type \"{}\" (allowed: image/jpeg, image/png, image/webp, image/gif, application/pdf)",
                blob.content_type
            )));
        }
        loaded.push(LoadedBlob {
            content_type: blob.content_type,
            bytes,
        });
    }
    Ok(loaded)
}

/// Streaming delta callback returning `ControlFlow::Break(())` on cancellation.
pub type DeltaCallback<'a> = dyn FnMut(&str) -> ControlFlow<()> + 'a;

/// Shared Homestead-wide AI Service.
pub struct AiService;

impl AiService {
    /// Computes the caller's live AI capabilities, respecting scopes (`ai:use`,
    /// `ai:vision` + `blobs:read`), per-app `local_only` lock, and remaining daily quota.
    pub fn capabilities_for(
        store: &Store,
        principal: &Principal,
        sandbox_stub: bool,
    ) -> std::result::Result<AiCapabilities, AiError> {
        let app_id = match principal {
            Principal::App { id, .. } => Some(id.as_str()),
            _ => None,
        };
        let policy = match app_id {
            Some(id) => store.app_ai_policy(id)?,
            None => homestead_core::ai::AppAiPolicy {
                app_id: String::new(),
                local_only: false,
                daily_call_limit: None,
                daily_token_limit: None,
                update_time: String::new(),
            },
        };
        if !principal.has_exact_scope("ai:use") {
            return Ok(AiCapabilities {
                available: false,
                tiers: AiTiersCapabilities {
                    fast: false,
                    smart: false,
                    vision: false,
                },
                local_only: policy.local_only,
                remaining_today: 0,
            });
        }
        let can_vision =
            principal.has_exact_scope("ai:vision") && principal.can(Access::Read, "blobs");

        if sandbox_stub {
            return Ok(AiCapabilities {
                available: true,
                tiers: AiTiersCapabilities {
                    fast: true,
                    smart: true,
                    vision: can_vision,
                },
                local_only: policy.local_only,
                remaining_today: homestead_core::ai::DEFAULT_DAILY_CALLS_LOCAL,
            });
        }

        let settings = store.ai_settings()?;
        let cloud_key = store.ai_cloud_api_key()?;
        let tier_usable = |tier_name: &str| -> Option<&'static str> {
            let target = resolve_tier_target(&settings, cloud_key.as_deref(), tier_name).ok()?;
            let kind = target.provider_kind();
            if policy.local_only && kind == "cloud" {
                return None;
            }
            Some(kind)
        };
        let fast_kind = tier_usable("fast");
        let smart_kind = tier_usable("smart");
        let vision_kind = if can_vision {
            tier_usable("vision")
        } else {
            None
        };
        let any_cloud = [fast_kind, smart_kind, vision_kind]
            .into_iter()
            .flatten()
            .any(|k| k == "cloud");
        let any_tier = fast_kind.is_some() || smart_kind.is_some() || vision_kind.is_some();

        let remaining_today = if let Some(id) = app_id {
            let today = utc_today();
            let usage = store.ai_usage_today(id, &today)?;
            let call_limit = policy.daily_call_limit.unwrap_or(if any_cloud {
                settings.default_daily_calls_cloud
            } else {
                settings.default_daily_calls_local
            });
            let token_exhausted = if any_cloud {
                let tlim = policy
                    .daily_token_limit
                    .unwrap_or(settings.default_daily_tokens_cloud);
                usage.input_tokens.saturating_add(usage.output_tokens) >= tlim
            } else if let Some(tlim) = policy.daily_token_limit {
                usage.input_tokens.saturating_add(usage.output_tokens) >= tlim
            } else {
                false
            };
            if token_exhausted {
                0
            } else {
                call_limit.saturating_sub(usage.call_count)
            }
        } else {
            settings
                .default_daily_calls_local
                .max(settings.default_daily_calls_cloud)
        };

        Ok(AiCapabilities {
            available: any_tier && remaining_today > 0,
            tiers: AiTiersCapabilities {
                fast: fast_kind.is_some(),
                smart: smart_kind.is_some(),
                vision: vision_kind.is_some(),
            },
            local_only: policy.local_only,
            remaining_today,
        })
    }

    /// Runs a non-streaming AI generation request with full scope, blob,
    /// `local_only`, quota, structured-JSON validation + 1 repair retry, and
    /// audit logging enforcement.
    pub fn generate(
        store: &Store,
        ctx: &AiContext<'_>,
        req: &AiRequest,
    ) -> std::result::Result<AiResponse, AiError> {
        Self::execute_internal(store, ctx, req, None)
    }

    /// Runs a streaming AI generation request (invoking `on_delta` per chunk
    /// and aborting early when `on_delta` returns `ControlFlow::Break(())`).
    /// If `req.schema` is supplied, validates the completed output (with at
    /// most 1 repair retry if invalid).
    pub fn generate_stream(
        store: &Store,
        ctx: &AiContext<'_>,
        req: &AiRequest,
        on_delta: &mut dyn FnMut(&str) -> ControlFlow<()>,
    ) -> std::result::Result<AiResponse, AiError> {
        Self::execute_internal(store, ctx, req, Some(on_delta))
    }

    fn execute_internal(
        store: &Store,
        ctx: &AiContext<'_>,
        req: &AiRequest,
        mut on_delta: Option<&mut DeltaCallback<'_>>,
    ) -> std::result::Result<AiResponse, AiError> {
        let started = Instant::now();
        let actor = ctx.actor();

        // 1. Scope checks BEFORE quota
        if !ctx.principal.has_exact_scope("ai:use") {
            return Err(AiError::PermissionDenied(
                "caller lacks required \"ai:use\" permission".into(),
            ));
        }
        if !req.blobs.is_empty() {
            if !ctx.principal.has_exact_scope("ai:vision") {
                return Err(AiError::PermissionDenied(
                    "attaching blobs to AI requires \"ai:vision\" permission".into(),
                ));
            }
            if !ctx.principal.can(Access::Read, "blobs") {
                return Err(AiError::PermissionDenied(
                    "attaching blobs to AI requires \"blobs:read\" permission".into(),
                ));
            }
        }

        // 2. Request validation BEFORE quota
        let tier = match req.tier.as_deref() {
            Some(t) => {
                if !matches!(t, "fast" | "smart" | "vision") {
                    return Err(AiError::InvalidRequest(format!(
                        "tier must be fast, smart, or vision (got \"{t}\")"
                    )));
                }
                t
            }
            None => {
                if !req.blobs.is_empty() {
                    "vision"
                } else {
                    "fast"
                }
            }
        };
        if req.prompt.trim().is_empty() && req.blobs.is_empty() {
            return Err(AiError::InvalidRequest(
                "prompt or blobs must be provided".into(),
            ));
        }
        if req.max_tokens == Some(0) {
            return Err(AiError::InvalidRequest(
                "max_tokens must be at least 1".into(),
            ));
        }
        if let Some(schema) = &req.schema {
            validate_schema_definition(schema).map_err(AiError::InvalidRequest)?;
        }
        let blobs = load_and_validate_blobs(store, ctx.principal, &req.blobs)?;
        let blob_count = blobs.len() as u32;

        // 3. Sandbox stub mode (zero network I/O)
        if ctx.sandbox_stub {
            let resp = generate_stub_response(req, tier);
            if let Some(cb) = on_delta.as_deref_mut() {
                if let Some(text) = resp.text.as_deref() {
                    let _ = cb(text);
                }
            }
            let _ = store.log_ai_access(
                &actor,
                tier,
                "sandbox_stub",
                blob_count,
                0,
                0,
                started.elapsed().as_millis() as u64,
                "ok",
            );
            return Ok(resp);
        }

        // 4. Resolve tier -> provider
        let settings = store.ai_settings()?;
        let cloud_key = store.ai_cloud_api_key()?;
        let target = resolve_tier_target(&settings, cloud_key.as_deref(), tier)?;
        let provider_kind = target.provider_kind();

        // 5. Strict per-app local_only privacy lock BEFORE quota
        let app_policy = if ctx.enforce_app_policy {
            if let Some(app_id) = ctx.app_id() {
                let pol = store.app_ai_policy(app_id)?;
                if pol.local_only && provider_kind == "cloud" {
                    let _ = store.log_ai_access(
                        &actor,
                        tier,
                        provider_kind,
                        blob_count,
                        0,
                        0,
                        started.elapsed().as_millis() as u64,
                        "local_only_blocked",
                    );
                    return Err(AiError::LocalOnlyBlocked(
                        "this app is locked to local AI on this computer only; cloud AI is blocked"
                            .into(),
                    ));
                }
                Some((app_id.to_string(), pol))
            } else {
                None
            }
        } else {
            None
        };

        // 6. Atomic daily quota check & reservation
        let today = utc_today();
        if let Some((ref app_id, ref pol)) = app_policy {
            let is_cloud = provider_kind == "cloud";
            let call_limit = pol.daily_call_limit.unwrap_or(if is_cloud {
                settings.default_daily_calls_cloud
            } else {
                settings.default_daily_calls_local
            });
            let token_limit = if is_cloud {
                Some(
                    pol.daily_token_limit
                        .unwrap_or(settings.default_daily_tokens_cloud),
                )
            } else {
                pol.daily_token_limit
            };
            if let Err(err) =
                store.check_and_reserve_ai_quota(app_id, &today, call_limit, token_limit)
            {
                let _ = store.log_ai_access(
                    &actor,
                    tier,
                    provider_kind,
                    blob_count,
                    0,
                    0,
                    started.elapsed().as_millis() as u64,
                    "quota_exceeded",
                );
                return Err(AiError::from(err));
            }
        }

        // 7. Dispatch to provider adapter (streaming or non-streaming)
        let system = schema_system_instruction(req.system.as_deref(), req.schema.as_ref());
        let timeout = ctx
            .timeout
            .unwrap_or_else(|| default_timeout(provider_kind, tier));
        let want_json = req.schema.is_some();

        let first_attempt = if let Some(cb) = on_delta {
            match &target {
                ResolvedTarget::Local { base_url, model } => stream_openai_compat(
                    base_url,
                    None,
                    model,
                    system.as_deref(),
                    &req.prompt,
                    &blobs,
                    want_json,
                    req.max_tokens,
                    timeout,
                    cb,
                ),
                ResolvedTarget::Cloud {
                    kind,
                    base_url,
                    api_key,
                    model,
                } => {
                    if kind == "anthropic" {
                        stream_anthropic(
                            base_url,
                            api_key,
                            model,
                            system.as_deref(),
                            &req.prompt,
                            &blobs,
                            req.max_tokens,
                            timeout,
                            cb,
                        )
                    } else {
                        stream_openai_compat(
                            base_url,
                            Some(api_key),
                            model,
                            system.as_deref(),
                            &req.prompt,
                            &blobs,
                            want_json,
                            req.max_tokens,
                            timeout,
                            cb,
                        )
                    }
                }
            }
        } else {
            dispatch_once(
                &target,
                system.as_deref(),
                &req.prompt,
                &blobs,
                want_json,
                req.max_tokens,
                None,
                timeout,
            )
        };

        let (mut text, mut usage) = match first_attempt {
            Ok(pair) => pair,
            Err(err) => {
                let _ = store.log_ai_access(
                    &actor,
                    tier,
                    provider_kind,
                    blob_count,
                    0,
                    0,
                    started.elapsed().as_millis() as u64,
                    "error",
                );
                return Err(err);
            }
        };

        // 8. Structured JSON validation + at most 1 automatic repair retry
        let data = if let Some(schema) = &req.schema {
            match parse_and_validate_structured(&text, schema) {
                Ok(valid) => {
                    text = serde_json::to_string(&valid).unwrap_or(text);
                    Some(valid)
                }
                Err(first_err) => {
                    let retry = dispatch_once(
                        &target,
                        system.as_deref(),
                        &req.prompt,
                        &blobs,
                        true,
                        req.max_tokens,
                        Some((&text, &first_err)),
                        timeout,
                    );
                    match retry {
                        Ok((retry_text, retry_usage)) => {
                            usage.input_tokens =
                                usage.input_tokens.saturating_add(retry_usage.input_tokens);
                            usage.output_tokens =
                                usage.output_tokens.saturating_add(retry_usage.output_tokens);
                            match parse_and_validate_structured(&retry_text, schema) {
                                Ok(valid) => {
                                    text = serde_json::to_string(&valid).unwrap_or(retry_text);
                                    Some(valid)
                                }
                                Err(second_err) => {
                                    if let Some((ref app_id, _)) = app_policy {
                                        let _ = store.add_ai_token_usage(
                                            app_id,
                                            &today,
                                            usage.input_tokens,
                                            usage.output_tokens,
                                        );
                                    }
                                    let _ = store.log_ai_access(
                                        &actor,
                                        tier,
                                        provider_kind,
                                        blob_count,
                                        usage.input_tokens,
                                        usage.output_tokens,
                                        started.elapsed().as_millis() as u64,
                                        "error",
                                    );
                                    return Err(AiError::UpstreamError(format!(
                                        "AI provider returned invalid structured JSON after retry: {second_err}"
                                    )));
                                }
                            }
                        }
                        Err(retry_err) => {
                            if let Some((ref app_id, _)) = app_policy {
                                let _ = store.add_ai_token_usage(
                                    app_id,
                                    &today,
                                    usage.input_tokens,
                                    usage.output_tokens,
                                );
                            }
                            let _ = store.log_ai_access(
                                &actor,
                                tier,
                                provider_kind,
                                blob_count,
                                usage.input_tokens,
                                usage.output_tokens,
                                started.elapsed().as_millis() as u64,
                                "error",
                            );
                            return Err(retry_err);
                        }
                    }
                }
            }
        } else {
            None
        };

        // 9. Update token usage & write dual audit logs
        if let Some((ref app_id, _)) = app_policy {
            let _ = store.add_ai_token_usage(app_id, &today, usage.input_tokens, usage.output_tokens);
        }
        let _ = store.log_ai_access(
            &actor,
            tier,
            provider_kind,
            blob_count,
            usage.input_tokens,
            usage.output_tokens,
            started.elapsed().as_millis() as u64,
            "ok",
        );

        Ok(AiResponse {
            text: Some(text),
            data,
            tier: tier.to_string(),
            provider_kind: provider_kind.to_string(),
            usage,
        })
    }
}

/// Best-effort helper used by the Steward (`crates/hub/src/steward.rs`) to word
/// merge proposals on the `fast` tier via the shared `AiService`.
pub fn generate_for_steward(hub: &Hub, prompt: &str, max_tokens: u32) -> Option<String> {
    let admin = Principal::Person {
        id: "steward".into(),
        role: homestead_core::Role::Admin,
    };
    let ctx = AiContext {
        principal: &admin,
        actor_override: Some("steward"),
        enforce_app_policy: false,
        sandbox_stub: false,
        timeout: Some(Duration::from_secs(20)),
    };
    let req = AiRequest {
        prompt: prompt.to_string(),
        tier: Some("fast".into()),
        max_tokens: Some(max_tokens),
        ..AiRequest::default()
    };
    let resp = AiService::generate(&hub.store, &ctx, &req).ok()?;
    let text = resp.text?.trim().to_string();
    (!text.is_empty() && text.len() < 600).then_some(text)
}

// ---------- Local Model Discovery ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedModel {
    pub name: String,
    pub vision: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DetectedAiProvider {
    /// `"ollama" | "lm_studio"`
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub models: Vec<DetectedModel>,
}

/// Infers whether a local model supports vision inputs from its name and
/// optional Ollama family metadata.
pub fn infer_vision_capability(name: &str, families: &[String]) -> bool {
    let lower = name.to_ascii_lowercase();
    for needle in [
        "vision",
        "llava",
        "bakllava",
        "moondream",
        "minicpm-v",
        "qwen2-vl",
        "qwen2.5-vl",
        "qwen2.5vl",
        "pixtral",
        "internvl",
        "cogvlm",
        "yi-vl",
        "gemma3",
        "gemma-3",
        "multimodal",
        "mistral-small3.1",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }
    families.iter().any(|f| {
        let fl = f.to_ascii_lowercase();
        fl.contains("clip") || fl.contains("mllama") || fl.contains("vl") || fl.contains("vision")
    })
}

fn probe_ollama_models(base: &str) -> Option<DetectedAiProvider> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() || !crate::steward::is_loopback_http_url(base) {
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
    let models: Vec<DetectedModel> = arr
        .iter()
        .filter_map(|m| {
            let name = m
                .get("name")
                .or_else(|| m.get("model"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let families: Vec<String> = m
                .get("details")
                .and_then(|d| d.get("families"))
                .and_then(Value::as_array)
                .map(|fs| {
                    fs.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let vision = m
                .get("vision")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| infer_vision_capability(&name, &families));
            Some(DetectedModel { name, vision })
        })
        .collect();
    Some(DetectedAiProvider {
        kind: "ollama".into(),
        name: "Ollama".into(),
        base_url: base.to_string(),
        models,
    })
}

fn probe_lmstudio_models(base: &str) -> Option<DetectedAiProvider> {
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() || !crate::steward::is_loopback_http_url(base) {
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
    let models: Vec<DetectedModel> = arr
        .iter()
        .filter_map(|m| {
            let name = m
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let vision = m
                .get("vision")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| infer_vision_capability(&name, &[]));
            Some(DetectedModel { name, vision })
        })
        .collect();
    Some(DetectedAiProvider {
        kind: "lm_studio".into(),
        name: "LM Studio".into(),
        base_url: base.to_string(),
        models,
    })
}

// ---------- Admin HTTP Handlers ----------

fn settings_response(settings: &AiSettings) -> std::result::Result<Value, ApiError> {
    let mut v =
        serde_json::to_value(settings).map_err(|e| ApiError(Error::Internal(e.to_string())))?;
    v["path"] = "homestead/ai-settings".into();
    Ok(v)
}

/// `GET /v1/homestead/ai-settings` (admins only; redacts API key to `has_api_key: bool`).
pub async fn get_settings(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let s = hub.store.ai_settings()?;
    ok_json(settings_response(&s)?)
}

fn parse_tier_patch(current: &TierAssignment, val: &Value) -> std::result::Result<TierAssignment, ApiError> {
    let obj = val
        .as_object()
        .ok_or_else(|| ApiError(Error::invalid("tier assignment must be a JSON object")))?;
    let mut next = current.clone();
    if let Some(p) = obj.get("provider") {
        next.provider = p
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("tier.provider must be a string")))?
            .to_string();
    }
    if let Some(m) = obj.get("model") {
        next.model = m
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("tier.model must be a string")))?
            .to_string();
    }
    Ok(next)
}

/// `PATCH /v1/homestead/ai-settings` (admins only).
pub async fn patch_settings(
    State(hub): State<AppState>,
    Auth(who): Auth,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    let body = crate::parse_json(&body)?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(Error::invalid("ai-settings body must be a JSON object")))?;

    let mut next = hub.store.ai_settings()?;
    let mut api_key_update: Option<Option<String>> = None;

    if let Some(m) = obj.get("mode") {
        next.mode = m
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("mode must be a string")))?
            .to_string();
    }
    if let Some(lp) = obj.get("local_provider") {
        if lp.is_null() {
            next.local_provider = None;
        } else {
            let parsed: LocalProviderConfig = serde_json::from_value(lp.clone())
                .map_err(|e| ApiError(Error::invalid(format!("local_provider: {e}"))))?;
            next.local_provider = Some(parsed);
        }
    }
    if let Some(cp) = obj.get("cloud_provider") {
        if cp.is_null() {
            next.cloud_provider = None;
            api_key_update = Some(None);
        } else {
            let cp_obj = cp
                .as_object()
                .ok_or_else(|| ApiError(Error::invalid("cloud_provider must be an object")))?;
            if let Some(key_val) = cp_obj.get("api_key") {
                if key_val.is_null() {
                    api_key_update = Some(None);
                } else if let Some(s) = key_val.as_str() {
                    api_key_update = Some(Some(s.to_string()));
                } else {
                    return Err(ApiError(Error::invalid(
                        "cloud_provider.api_key must be a string or null",
                    )));
                }
            }
            let existing_cp = next.cloud_provider.clone();
            let kind = match cp_obj.get("kind") {
                Some(v) => v
                    .as_str()
                    .ok_or_else(|| ApiError(Error::invalid("cloud_provider.kind must be a string")))?
                    .to_string(),
                None => existing_cp
                    .as_ref()
                    .map(|c| c.kind.clone())
                    .ok_or_else(|| ApiError(Error::invalid("cloud_provider.kind is required")))?,
            };
            let base_url = match cp_obj.get("base_url") {
                Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_str()
                        .ok_or_else(|| {
                            ApiError(Error::invalid("cloud_provider.base_url must be a string"))
                        })?
                        .to_string(),
                ),
                None => existing_cp.and_then(|c| c.base_url),
            };
            next.cloud_provider = Some(CloudProviderConfig {
                kind,
                base_url,
                has_api_key: false,
            });
        }
    }
    if let Some(key_val) = obj.get("cloud_api_key") {
        if key_val.is_null() {
            api_key_update = Some(None);
        } else if let Some(s) = key_val.as_str() {
            api_key_update = Some(Some(s.to_string()));
        } else {
            return Err(ApiError(Error::invalid(
                "cloud_api_key must be a string or null",
            )));
        }
    }
    if let Some(tiers_val) = obj.get("tiers") {
        let tiers_obj = tiers_val
            .as_object()
            .ok_or_else(|| ApiError(Error::invalid("tiers must be a JSON object")))?;
        if let Some(v) = tiers_obj.get("fast") {
            next.tiers.fast = parse_tier_patch(&next.tiers.fast, v)?;
        }
        if let Some(v) = tiers_obj.get("smart") {
            next.tiers.smart = parse_tier_patch(&next.tiers.smart, v)?;
        }
        if let Some(v) = tiers_obj.get("vision") {
            next.tiers.vision = parse_tier_patch(&next.tiers.vision, v)?;
        }
        if let Some(v) = tiers_obj.get("embed") {
            if v.is_null() {
                next.tiers.embed = None;
            } else {
                let cur = next.tiers.embed.clone().unwrap_or_default();
                next.tiers.embed = Some(parse_tier_patch(&cur, v)?);
            }
        }
    }
    if let Some(v) = obj.get("default_daily_calls_local") {
        let n = v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                ApiError(Error::invalid(
                    "default_daily_calls_local must be a positive integer",
                ))
            })?;
        next.default_daily_calls_local = n;
    }
    if let Some(v) = obj.get("default_daily_calls_cloud") {
        let n = v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                ApiError(Error::invalid(
                    "default_daily_calls_cloud must be a positive integer",
                ))
            })?;
        next.default_daily_calls_cloud = n;
    }
    if let Some(v) = obj.get("default_daily_tokens_cloud") {
        let n = v.as_u64().ok_or_else(|| {
            ApiError(Error::invalid(
                "default_daily_tokens_cloud must be a positive integer",
            ))
        })?;
        next.default_daily_tokens_cloud = n;
    }

    let key_ref = api_key_update.as_ref().map(|inner| inner.as_deref());
    let saved = hub.store.set_ai_settings(&next, key_ref)?;
    hub.store
        .log_auth(&who.path(), "ai_settings.update", "homestead/ai-settings")?;
    ok_json(settings_response(&saved)?)
}

/// `GET /v1/homestead/ai-models` (admins only).
///
/// Loopback-only 1.5s auto-detection of local Ollama and LM Studio models,
/// tagged with `{ name, vision: bool }`. Mockable in tests via SQLite settings
/// keys `ai_probe_ollama_url` / `steward_ollama_base` and
/// `ai_probe_lm_studio_url` / `steward_lmstudio_base` (still strictly loopback).
pub async fn list_models(State(hub): State<AppState>, Auth(who): Auth) -> ApiResult {
    who.require_admin()?;
    let ollama_base = hub
        .store
        .setting("ai_probe_ollama_url")?
        .or(hub.store.setting("steward_ollama_base")?)
        .unwrap_or_else(|| DEFAULT_OLLAMA_BASE.to_string());
    let lmstudio_base = hub
        .store
        .setting("ai_probe_lm_studio_url")?
        .or(hub.store.setting("steward_lmstudio_base")?)
        .unwrap_or_else(|| DEFAULT_LMSTUDIO_BASE.to_string());

    let ollama_task = tokio::task::spawn_blocking(move || probe_ollama_models(&ollama_base));
    let lmstudio_task = tokio::task::spawn_blocking(move || probe_lmstudio_models(&lmstudio_base));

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

/// `POST /v1/homestead/ai-settings:test` (admins only).
pub async fn test_settings(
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
    let tier = match body.get("tier") {
        None | Some(Value::Null) => "fast".to_string(),
        Some(v) => v
            .as_str()
            .ok_or_else(|| ApiError(Error::invalid("tier must be a string")))?
            .to_string(),
    };
    if !matches!(tier.as_str(), "fast" | "smart" | "vision") {
        return Err(ApiError(Error::invalid(
            "tier must be fast, smart, or vision",
        )));
    }

    let settings = hub.store.ai_settings()?;
    let cloud_key = hub.store.ai_cloud_api_key()?;
    let resolved = resolve_tier_target(&settings, cloud_key.as_deref(), &tier);
    let (model, provider_kind) = match &resolved {
        Ok(t) => (t.model().to_string(), t.provider_kind().to_string()),
        Err(_) => {
            let assign = settings.tier(&tier).cloned().unwrap_or_default();
            (assign.model, assign.provider)
        }
    };

    let hub_clone = hub.clone();
    let tier_clone = tier.clone();
    let who_clone = who.clone();
    let started = Instant::now();
    let result = tokio::task::spawn_blocking(move || {
        let ctx = AiContext {
            principal: &who_clone,
            actor_override: None,
            enforce_app_policy: false,
            sandbox_stub: false,
            timeout: Some(Duration::from_secs(15)),
        };
        let req = AiRequest {
            prompt: "Reply with the single word OK.".into(),
            tier: Some(tier_clone),
            max_tokens: Some(16),
            ..AiRequest::default()
        };
        AiService::generate(&hub_clone.store, &ctx, &req)
    })
    .await
    .map_err(|e| ApiError(Error::Internal(e.to_string())))?;

    let latency_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(resp) => ok_json(json!({
            "ok": true,
            "tier": resp.tier,
            "model": model,
            "provider_kind": resp.provider_kind,
            "latency_ms": latency_ms,
        })),
        Err(err) => ok_json(json!({
            "ok": false,
            "tier": tier,
            "model": model,
            "provider_kind": provider_kind,
            "latency_ms": latency_ms,
            "error": err.to_string(),
        })),
    }
}

fn ensure_app_exists(store: &Store, app_id: &str) -> std::result::Result<(), ApiError> {
    if store.app(app_id).is_ok() || store.app_approval(app_id)?.is_some() {
        Ok(())
    } else {
        Err(ApiError(Error::NotFound(format!(
            "apps/{app_id} not found"
        ))))
    }
}

fn policy_json(store: &Store, app_id: &str) -> std::result::Result<Value, ApiError> {
    let policy = store.app_ai_policy(app_id)?;
    let today = utc_today();
    let usage = store.ai_usage_today(app_id, &today)?;
    Ok(json!({
        "path": format!("apps/{app_id}/ai-policy"),
        "app_id": policy.app_id,
        "local_only": policy.local_only,
        "daily_call_limit": policy.daily_call_limit,
        "daily_token_limit": policy.daily_token_limit,
        "update_time": policy.update_time,
        "usage_today": {
            "utc_date": usage.utc_date,
            "call_count": usage.call_count,
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
        }
    }))
}

/// `GET /v1/apps/{id}/ai-policy` (admins only).
pub async fn get_app_policy(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
) -> ApiResult {
    who.require_admin()?;
    ensure_app_exists(&hub.store, &id)?;
    ok_json(policy_json(&hub.store, &id)?)
}

/// `PATCH /v1/apps/{id}/ai-policy` (admins only).
pub async fn patch_app_policy(
    State(hub): State<AppState>,
    Auth(who): Auth,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> ApiResult {
    who.require_admin()?;
    ensure_app_exists(&hub.store, &id)?;
    let body = crate::parse_json(&body)?;
    let obj = body
        .as_object()
        .ok_or_else(|| ApiError(Error::invalid("ai-policy body must be a JSON object")))?;

    let local_only = match obj.get("local_only") {
        None => None,
        Some(v) => Some(
            v.as_bool()
                .ok_or_else(|| ApiError(Error::invalid("local_only must be a boolean")))?,
        ),
    };
    let daily_call_limit = match obj.get("daily_call_limit") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let n = v
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| {
                    ApiError(Error::invalid(
                        "daily_call_limit must be a positive integer or null",
                    ))
                })?;
            Some(Some(n))
        }
    };
    let daily_token_limit = match obj.get("daily_token_limit") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                ApiError(Error::invalid(
                    "daily_token_limit must be a positive integer or null",
                ))
            })?;
            Some(Some(n))
        }
    };

    hub.store
        .set_app_ai_policy(&id, local_only, daily_call_limit, daily_token_limit)?;
    hub.store.log_auth(
        &who.path(),
        "app_ai_policy.update",
        &format!("apps/{id}/ai-policy"),
    )?;
    ok_json(policy_json(&hub.store, &id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use homestead_core::ai::TierMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn spawn_mock_http(replies: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = captured.clone();
        std::thread::spawn(move || {
            for (status, body) in replies {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let headers = String::from_utf8_lossy(&buf[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if buf.len() >= end + content_len {
                            break;
                        }
                    }
                }
                captured_clone
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_string());
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), captured)
    }

    #[test]
    fn schema_validation_and_fence_stripping() {
        let schema = json!({
            "type": "object",
            "required": ["aisle", "count"],
            "properties": {
                "aisle": { "type": "string", "enum": ["Produce", "Dairy", "Bakery"] },
                "count": { "type": "integer" },
                "tags": { "type": "array", "items": { "type": "string" } }
            }
        });
        validate_schema_definition(&schema).unwrap();

        let fenced = "```json\n{\"aisle\":\"Produce\",\"count\":3,\"tags\":[\"fresh\"]}\n```";
        let parsed = parse_and_validate_structured(fenced, &schema).unwrap();
        assert_eq!(parsed["aisle"], "Produce");

        // Wrong enum
        assert!(parse_and_validate_structured(
            r#"{"aisle":"Hardware","count":1}"#,
            &schema
        )
        .is_err());
        // Missing required
        assert!(parse_and_validate_structured(r#"{"aisle":"Dairy"}"#, &schema).is_err());
        // Non-integer for integer field
        assert!(parse_and_validate_structured(
            r#"{"aisle":"Bakery","count":2.5}"#,
            &schema
        )
        .is_err());
        // Invalid schema definition
        assert!(validate_schema_definition(&json!({"type": "nonsense"})).is_err());
        assert!(validate_schema_definition(&json!({"enum": []})).is_err());
    }

    #[test]
    fn deterministic_sandbox_stub_conforms_to_any_schema() {
        let schema = json!({
            "type": "object",
            "required": ["merchant", "total", "category", "paid", "items"],
            "properties": {
                "merchant": { "type": "string" },
                "total": { "type": "number" },
                "category": { "type": "string", "enum": ["Groceries", "Dining"] },
                "paid": { "type": "boolean" },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["name", "qty"],
                        "properties": {
                            "name": { "type": "string" },
                            "qty": { "type": "integer" }
                        }
                    }
                }
            }
        });
        let req = AiRequest {
            prompt: "parse receipt".into(),
            schema: Some(schema.clone()),
            ..AiRequest::default()
        };
        let r1 = generate_stub_response(&req, "fast");
        let r2 = generate_stub_response(&req, "fast");
        assert_eq!(r1, r2);
        assert_eq!(r1.provider_kind, "sandbox_stub");
        let data = r1.data.unwrap();
        validate_json_against_schema(&data, &schema, "$").unwrap();
        assert_eq!(data["category"], "Groceries");
        assert_eq!(data["merchant"], "sample_merchant");
        assert_eq!(data["total"], 0);
        assert_eq!(data["paid"], false);
        assert_eq!(data["items"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn structured_json_repair_retry_succeeds_once_without_double_charging_quota() {
        let (base_url, captured) = spawn_mock_http(vec![
            (
                200,
                json!({
                    "choices": [{ "message": { "content": "Sure, here it is: not valid json" } }],
                    "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
                })
                .to_string(),
            ),
            (
                200,
                json!({
                    "choices": [{ "message": { "content": "{\"aisle\":\"Produce\"}" } }],
                    "usage": { "prompt_tokens": 20, "completion_tokens": 8 }
                })
                .to_string(),
            ),
        ]);

        let store = Store::open_in_memory().unwrap();
        store
            .set_ai_settings(
                &AiSettings {
                    mode: "local".into(),
                    local_provider: Some(LocalProviderConfig {
                        kind: "ollama".into(),
                        base_url,
                    }),
                    cloud_provider: None,
                    tiers: TierMap {
                        fast: TierAssignment {
                            provider: "local".into(),
                            model: "llama3.2".into(),
                        },
                        ..TierMap::default()
                    },
                    ..AiSettings::default()
                },
                None,
            )
            .unwrap();
        let app = Principal::App {
            id: "grocery-list".into(),
            scopes: vec!["ai:use".into()],
            extensions: vec![],
            granted: vec![],
            person: None,
        };
        let ctx = AiContext::for_principal(&app, false);
        let req = AiRequest {
            prompt: "Classify apples".into(),
            schema: Some(json!({
                "type": "object",
                "required": ["aisle"],
                "properties": { "aisle": { "type": "string", "enum": ["Produce", "Dairy"] } }
            })),
            ..AiRequest::default()
        };
        let resp = AiService::generate(&store, &ctx, &req).unwrap();
        assert_eq!(resp.data.unwrap()["aisle"], "Produce");
        assert_eq!(resp.usage.input_tokens, 30);
        assert_eq!(resp.usage.output_tokens, 13);
        assert_eq!(captured.lock().unwrap().len(), 2);

        // Call quota charged only ONCE for the logical call + repair retry
        let usage = store.ai_usage_today("grocery-list", &utc_today()).unwrap();
        assert_eq!(usage.call_count, 1);
        assert_eq!(usage.input_tokens, 30);
        assert_eq!(usage.output_tokens, 13);
    }

    #[test]
    fn local_only_blocks_cloud_without_fallback_or_quota_charge() {
        let store = Store::open_in_memory().unwrap();
        store
            .set_ai_settings(
                &AiSettings {
                    mode: "cloud".into(),
                    local_provider: None,
                    cloud_provider: Some(CloudProviderConfig {
                        kind: "anthropic".into(),
                        base_url: Some("http://127.0.0.1:9".into()),
                        has_api_key: false,
                    }),
                    tiers: TierMap {
                        fast: TierAssignment {
                            provider: "cloud".into(),
                            model: "claude-haiku-4-5".into(),
                        },
                        ..TierMap::default()
                    },
                    ..AiSettings::default()
                },
                Some(Some("sk-ant-test")),
            )
            .unwrap();
        store
            .set_app_ai_policy("tax-scanner", Some(true), None, None)
            .unwrap();

        let app = Principal::App {
            id: "tax-scanner".into(),
            scopes: vec!["ai:use".into()],
            extensions: vec![],
            granted: vec![],
            person: None,
        };
        let caps = AiService::capabilities_for(&store, &app, false).unwrap();
        assert!(caps.local_only);
        assert!(!caps.available);
        assert!(!caps.tiers.fast);

        let ctx = AiContext::for_principal(&app, false);
        let err = AiService::generate(
            &store,
            &ctx,
            &AiRequest {
                prompt: "read W2".into(),
                ..AiRequest::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, AiError::LocalOnlyBlocked(_)));
        assert_eq!(err.code(), "local_only_required");
        assert_eq!(err.status_code(), StatusCode::FORBIDDEN);

        // Quota was NOT consumed
        let usage = store.ai_usage_today("tax-scanner", &utc_today()).unwrap();
        assert_eq!(usage.call_count, 0);

        // Audit log recorded local_only_blocked
        let logs = store.ai_access_log(Some("apps/tax-scanner"), 7).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].outcome, "local_only_blocked");
    }

    #[test]
    fn infer_vision_models() {
        assert!(infer_vision_capability("llava:latest", &[]));
        assert!(infer_vision_capability("llama3.2-vision:11b", &[]));
        assert!(infer_vision_capability("qwen2.5vl:7b", &[]));
        assert!(infer_vision_capability("gemma3:4b", &[]));
        assert!(infer_vision_capability("custom-model", &["clip".into()]));
        assert!(!infer_vision_capability("llama3.2:latest", &["llama".into()]));
    }
}

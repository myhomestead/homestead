//! Homestead-wide AI settings, per-app privacy locks (`local_only`), daily
//! quotas, secret isolation, and AI invocation audit logging.
//!
//! Non-secret configuration lives in SQLite (`settings["ai_settings"]`),
//! `app_ai_policies`, `ai_usage_daily`, and `ai_access_log`. Cloud AI API keys
//! are stored **outside** SQLite and `blob_dir` in a `0o600` sidecar file
//! (`<db>.ai-secrets`) plus an in-memory slot for `Store::open_in_memory()`,
//! so secrets are never included in `GET /v1/homestead/ai-settings` responses
//! or `.hsbackup` snapshots.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;

use crate::db::{params, DbConn as Connection, OptionalExt as OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::Store;
use crate::{timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_ai_policies (
    app_id            TEXT PRIMARY KEY,
    local_only        INTEGER NOT NULL DEFAULT 0,
    daily_call_limit  INTEGER,
    daily_token_limit INTEGER,
    update_time       TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ai_usage_daily (
    app_id        TEXT NOT NULL,
    utc_date      TEXT NOT NULL,
    call_count    INTEGER NOT NULL DEFAULT 0,
    input_tokens  INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    update_time   TEXT NOT NULL,
    PRIMARY KEY (app_id, utc_date)
);
CREATE TABLE IF NOT EXISTS ai_access_log (
    seq           INTEGER PRIMARY KEY AUTOINCREMENT,
    time          TEXT NOT NULL,
    actor         TEXT NOT NULL,
    tier          TEXT NOT NULL,
    provider_kind TEXT NOT NULL,
    blob_count    INTEGER NOT NULL DEFAULT 0,
    input_tokens  INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    latency_ms    INTEGER NOT NULL DEFAULT 0,
    outcome       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ai_access_log_by_time ON ai_access_log (time);
"#;

pub const DEFAULT_DAILY_CALLS_LOCAL: u32 = 100;
pub const DEFAULT_DAILY_CALLS_CLOUD: u32 = 50;
pub const DEFAULT_DAILY_TOKENS_CLOUD: u64 = 200_000;
const KEEP_DAYS: i64 = 90;

fn default_calls_local() -> u32 {
    DEFAULT_DAILY_CALLS_LOCAL
}

fn default_calls_cloud() -> u32 {
    DEFAULT_DAILY_CALLS_CLOUD
}

fn default_tokens_cloud() -> u64 {
    DEFAULT_DAILY_TOKENS_CLOUD
}

fn default_off() -> String {
    "off".to_string()
}

pub fn default_auth_mode() -> String {
    "api_key".to_string()
}

/// One saved "Sign in with ChatGPT" open-source registration and token set.
/// Stored strictly inside the `0o600` local sidecar (never in SQLite or backups).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChatGptProfile {
    pub client_id: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub id_token: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    /// Unix timestamp (seconds) when `access_token` expires.
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// True only when `chatgpt.tokens.use.direct` was granted and credentials are present.
    #[serde(default)]
    pub sharing_enabled: bool,
    #[serde(default)]
    pub saved_at: String,
}

impl ChatGptProfile {
    pub fn has_tokens(&self) -> bool {
        !self.access_token.trim().is_empty() || !self.refresh_token.trim().is_empty()
    }
}

/// Host-scoped OpenAI "Sign in with ChatGPT" state inside the `0o600` AI sidecar.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct ChatGptAuthStore {
    /// Persistent installation host identifier (`urn:uuid:...`), reused across
    /// restarts and account switches per OpenAI's open-source SIWC spec.
    #[serde(default)]
    pub ext_agent_host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_client_id: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ChatGptProfile>,
}

impl ChatGptAuthStore {
    pub fn is_empty(&self) -> bool {
        self.ext_agent_host_id.is_empty()
            && self.active_client_id.is_none()
            && self.profiles.is_empty()
    }

    pub fn active_profile(&self) -> Option<&ChatGptProfile> {
        let id = self.active_client_id.as_deref()?;
        self.profiles.iter().find(|p| p.client_id == id)
    }

    pub fn active_profile_mut(&mut self) -> Option<&mut ChatGptProfile> {
        let id = self.active_client_id.clone()?;
        self.profiles.iter_mut().find(|p| p.client_id == id)
    }
}

/// Structured local AI secret sidecar (`<db>.ai-secrets`, `0o600`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub(crate) struct AiSecrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_api_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_api_keys: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "ChatGptAuthStore::is_empty")]
    pub chatgpt: ChatGptAuthStore,
}

impl AiSecrets {
    pub fn is_empty(&self) -> bool {
        self.cloud_api_key
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
            && self.provider_api_keys.is_empty()
            && self.chatgpt.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocalProviderConfig {
    /// `"ollama" | "lm_studio" | "openai_compat"`
    pub kind: String,
    /// Loopback or private LAN URL (e.g. `"http://127.0.0.1:11434"`).
    pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CloudProviderConfig {
    /// `"anthropic" | "openai" | "gemini" | "openai_compat"`
    pub kind: String,
    /// `"api_key"` (default) or `"chatgpt_signin"` (when `kind == "openai"`).
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Computed output field indicating whether a cloud API key is configured
    /// for this provider. Raw API keys are NEVER serialized here or stored in SQLite.
    #[serde(default)]
    pub has_api_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TierAssignment {
    /// `"off" | "local" | "cloud"`
    #[serde(default = "default_off")]
    pub provider: String,
    #[serde(default)]
    pub model: String,
}

impl Default for TierAssignment {
    fn default() -> Self {
        Self {
            provider: default_off(),
            model: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TierMap {
    #[serde(default)]
    pub fast: TierAssignment,
    #[serde(default)]
    pub smart: TierAssignment,
    #[serde(default)]
    pub vision: TierAssignment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<TierAssignment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AiSettings {
    /// `"off" | "local" | "cloud" | "hybrid"`
    #[serde(default = "default_off")]
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_provider: Option<LocalProviderConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_provider: Option<CloudProviderConfig>,
    #[serde(default)]
    pub tiers: TierMap,
    #[serde(default = "default_calls_local")]
    pub default_daily_calls_local: u32,
    #[serde(default = "default_calls_cloud")]
    pub default_daily_calls_cloud: u32,
    #[serde(default = "default_tokens_cloud")]
    pub default_daily_tokens_cloud: u64,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            mode: default_off(),
            local_provider: None,
            cloud_provider: None,
            tiers: TierMap::default(),
            default_daily_calls_local: DEFAULT_DAILY_CALLS_LOCAL,
            default_daily_calls_cloud: DEFAULT_DAILY_CALLS_CLOUD,
            default_daily_tokens_cloud: DEFAULT_DAILY_TOKENS_CLOUD,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppAiPolicy {
    pub app_id: String,
    pub local_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_call_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_token_limit: Option<u64>,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AiUsageDaily {
    pub app_id: String,
    pub utc_date: String,
    pub call_count: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AiAuditEntry {
    pub seq: i64,
    pub time: String,
    pub actor: String,
    pub tier: String,
    pub provider_kind: String,
    pub blob_count: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub latency_ms: u64,
    pub outcome: String,
}

/// Returns today's UTC date formatted as `YYYY-MM-DD`.
pub fn utc_today() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// Validates that `raw` is an `http://` or `https://` URL pointing strictly at
/// loopback (`localhost`, `127.0.0.1`, `[::1]`) or private LAN addresses
/// (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `*.local`).
/// Public internet addresses and credentialed URLs are rejected.
pub fn is_local_or_lan_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Some(rest) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        return false;
    };
    if trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return false;
        };
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        };
        (ipv6, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return false;
        }
        (h, Some(p))
    } else {
        (authority, None)
    };

    if let Some(p) = port {
        if p.is_empty() || p.parse::<u16>().is_err() {
            return false;
        }
    }

    let lower = host.to_ascii_lowercase();
    if lower == "localhost" {
        return true;
    }
    if lower.ends_with(".local")
        && lower.len() > ".local".len()
        && !lower.starts_with('.')
        && lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                v4.is_loopback()
                    || o[0] == 10
                    || (o[0] == 172 && (16..=31).contains(&o[1]))
                    || (o[0] == 192 && o[1] == 168)
            }
            IpAddr::V6(v6) => {
                if v6.is_loopback() {
                    return true;
                }
                if let Some(v4) = v6.to_ipv4_mapped() {
                    let o = v4.octets();
                    return v4.is_loopback()
                        || o[0] == 10
                        || (o[0] == 172 && (16..=31).contains(&o[1]))
                        || (o[0] == 192 && o[1] == 168);
                }
                let s = v6.segments();
                (s[0] & 0xfe00) == 0xfc00
            }
        };
    }
    false
}

/// Validates that `raw` is a well-formed `http://` or `https://` URL with a
/// non-empty host and no embedded whitespace or credentials.
pub fn is_valid_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return false;
        };
        if ipv6.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        return tail.is_empty()
            || tail
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let host_ok = !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    let port_ok = port.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    host_ok && port_ok
}

/// Validates a cloud provider `base_url`:
/// - Always requires valid URL syntax with no credentials or control characters.
/// - Requires `https://` for any non-loopback host (never sends cloud API keys
///   in cleartext over a network).
/// - Rejects link-local / cloud metadata (`169.254.0.0/16`, `fe80::/10`) and
///   unspecified (`0.0.0.0`, `::`) addresses.
pub fn is_valid_cloud_base_url(raw: &str) -> bool {
    if !is_valid_http_url(raw) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        after_open.split_once(']').map(|(h, _)| h).unwrap_or("")
    } else {
        authority
            .rsplit_once(':')
            .map(|(h, _)| h)
            .unwrap_or(authority)
    };
    let lower = host.to_ascii_lowercase();
    let is_loopback = lower == "localhost"
        || host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !is_https && !is_loopback {
        return false;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        let blocked = match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                v4.is_unspecified() || (o[0] == 169 && o[1] == 254)
            }
            IpAddr::V6(v6) => {
                let s = v6.segments();
                v6.is_unspecified()
                    || (s[0] & 0xffc0) == 0xfe80
                    || v6.to_ipv4_mapped().is_some_and(|v4| {
                        let o = v4.octets();
                        v4.is_unspecified() || (o[0] == 169 && o[1] == 254)
                    })
            }
        };
        if blocked {
            return false;
        }
    }
    true
}

fn validate_tier(name: &str, tier: &TierAssignment) -> Result<()> {
    if !matches!(tier.provider.as_str(), "off" | "local" | "cloud") {
        return Err(Error::invalid(format!(
            "tiers.{name}.provider must be off, local, or cloud"
        )));
    }
    if tier.provider != "off" && tier.model.trim().is_empty() {
        return Err(Error::invalid(format!(
            "tiers.{name}.model must be non-empty when provider is {}",
            tier.provider
        )));
    }
    if tier.model.len() > 200 {
        return Err(Error::invalid(format!("tiers.{name}.model is too long")));
    }
    Ok(())
}

impl AiSettings {
    pub fn validate(&self) -> Result<()> {
        if !matches!(self.mode.as_str(), "off" | "local" | "cloud" | "hybrid") {
            return Err(Error::invalid(
                "mode must be off, local, cloud, or hybrid",
            ));
        }
        if let Some(local) = &self.local_provider {
            if !matches!(local.kind.as_str(), "ollama" | "lm_studio" | "openai_compat") {
                return Err(Error::invalid(
                    "local_provider.kind must be ollama, lm_studio, or openai_compat",
                ));
            }
            if !is_local_or_lan_url(&local.base_url) {
                return Err(Error::invalid(
                    "local_provider.base_url must be a loopback or private LAN address (e.g. http://127.0.0.1:11434)",
                ));
            }
        }
        if let Some(cloud) = &self.cloud_provider {
            if !matches!(
                cloud.kind.as_str(),
                "anthropic" | "openai" | "gemini" | "openai_compat"
            ) {
                return Err(Error::invalid(
                    "cloud_provider.kind must be anthropic, openai, gemini, or openai_compat",
                ));
            }
            if !matches!(cloud.auth_mode.as_str(), "api_key" | "chatgpt_signin") {
                return Err(Error::invalid(
                    "cloud_provider.auth_mode must be api_key or chatgpt_signin",
                ));
            }
            if cloud.auth_mode == "chatgpt_signin" && cloud.kind != "openai" {
                return Err(Error::invalid(
                    "cloud_provider.auth_mode chatgpt_signin is only supported for openai",
                ));
            }
            if let Some(url) = cloud.base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if !is_valid_cloud_base_url(url) {
                    return Err(Error::invalid(
                        "cloud_provider.base_url must be a valid https:// URL (http:// is only allowed for loopback testing)",
                    ));
                }
            } else if cloud.kind == "openai_compat" {
                return Err(Error::invalid(
                    "cloud_provider.base_url is required when cloud_provider.kind is openai_compat",
                ));
            }
        }
        validate_tier("fast", &self.tiers.fast)?;
        validate_tier("smart", &self.tiers.smart)?;
        validate_tier("vision", &self.tiers.vision)?;
        if let Some(embed) = &self.tiers.embed {
            validate_tier("embed", embed)?;
        }
        if self.default_daily_calls_local == 0 {
            return Err(Error::invalid(
                "default_daily_calls_local must be at least 1",
            ));
        }
        if self.default_daily_calls_cloud == 0 {
            return Err(Error::invalid(
                "default_daily_calls_cloud must be at least 1",
            ));
        }
        if self.default_daily_tokens_cloud == 0 {
            return Err(Error::invalid(
                "default_daily_tokens_cloud must be at least 1",
            ));
        }
        Ok(())
    }

    pub fn tier(&self, name: &str) -> Option<&TierAssignment> {
        match name {
            "fast" => Some(&self.tiers.fast),
            "smart" => Some(&self.tiers.smart),
            "vision" => Some(&self.tiers.vision),
            "embed" => self.tiers.embed.as_ref(),
            _ => None,
        }
    }
}

/// Reads structured AI secrets (API keys + ChatGPT OAuth) from the local `0o600` sidecar.
pub(crate) fn read_secrets_file(path: &Path) -> AiSecrets {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return AiSecrets::default();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return AiSecrets::default();
    }
    if let Ok(mut parsed) = serde_json::from_str::<AiSecrets>(trimmed) {
        parsed.cloud_api_key = parsed
            .cloud_api_key
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        parsed.provider_api_keys.retain(|_, v| !v.trim().is_empty());
        return parsed;
    }
    AiSecrets {
        cloud_api_key: Some(trimmed.to_string()),
        ..AiSecrets::default()
    }
}

/// Atomically writes or removes the local `0o600` sidecar secret file outside SQLite and `blob_dir`.
fn write_secrets_file(path: &Path, secrets: &AiSecrets) -> Result<()> {
    if secrets.is_empty() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::Internal(format!("can't clear ai secrets: {e}")));
            }
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| Error::Internal(format!("can't create secret dir: {e}")))?;
        }
    }
    let payload = serde_json::to_string(secrets)
        .map_err(|e| Error::Internal(format!("can't serialize ai secrets: {e}")))?;
    let tmp = path.with_extension(format!("ai-secrets.tmp.{}", crate::ids::random(8)));
    std::fs::write(&tmp, payload.as_bytes())
        .map_err(|e| Error::Internal(format!("can't write ai secrets: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::Internal(format!("can't chmod ai secrets: {e}")))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| Error::Internal(format!("can't save ai secrets: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Seeds a per-app AI policy inside an existing transaction if no row exists yet.
pub(crate) fn init_app_ai_policy_if_absent_conn(
    conn: &Connection,
    app_id: &str,
    default_local_only: bool,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO app_ai_policies (app_id, local_only, update_time)
         VALUES (?1, ?2, ?3)",
        params![app_id, i64::from(default_local_only), timefmt::now()],
    )?;
    Ok(())
}

/// Scrubs any legacy `steward.model.api_key` from a SQLite database connection
/// (used during migration and as defense-in-depth on backup snapshots).
pub(crate) fn scrub_legacy_steward_key_conn(conn: &Connection) -> Result<()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'steward'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = raw else {
        return Ok(());
    };
    let Ok(mut val) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    let has_key = val
        .get("model")
        .and_then(|m| m.get("api_key"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());
    if has_key {
        if let Some(model) = val.get_mut("model").and_then(Value::as_object_mut) {
            model.insert("api_key".into(), Value::String(String::new()));
        }
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('steward', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![val.to_string()],
        )?;
    }
    Ok(())
}

fn random_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

impl Store {
    /// Internal server-only lookup of the active/legacy cloud AI API key.
    /// NEVER serialized into API GET responses or `.hsbackup` snapshots.
    pub fn ai_cloud_api_key(&self) -> Result<Option<String>> {
        let active_kind = self
            .setting("ai_settings")?
            .and_then(|s| serde_json::from_str::<AiSettings>(&s).ok())
            .and_then(|s| s.cloud_provider.map(|c| c.kind));
        let guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        if let Some(kind) = active_kind.as_deref() {
            if let Some(k) = guard.provider_api_keys.get(kind) {
                if !k.trim().is_empty() {
                    return Ok(Some(k.clone()));
                }
            }
        }
        Ok(guard.cloud_api_key.clone())
    }

    /// Looks up the saved API key for a specific provider kind (`"openai"`,
    /// `"anthropic"`, `"gemini"`, `"openai_compat"`), falling back to the
    /// legacy single-key slot if no per-provider key was stored yet.
    pub fn ai_provider_api_key(&self, kind: &str) -> Result<Option<String>> {
        let guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        if let Some(k) = guard.provider_api_keys.get(kind) {
            if !k.trim().is_empty() {
                return Ok(Some(k.clone()));
            }
        }
        // Only fall back to legacy single key if no per-provider keys exist at all
        // or if the active cloud provider matches `kind`.
        if guard.provider_api_keys.is_empty() {
            return Ok(guard.cloud_api_key.clone());
        }
        Ok(None)
    }

    /// Lists which cloud provider kinds currently have a saved API key (never returns key material).
    pub fn ai_configured_key_providers(&self) -> Result<Vec<String>> {
        let active_kind = self
            .setting("ai_settings")?
            .and_then(|s| serde_json::from_str::<AiSettings>(&s).ok())
            .and_then(|s| s.cloud_provider.map(|c| c.kind));
        let guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        let mut out: Vec<String> = guard.provider_api_keys.keys().cloned().collect();
        if out.is_empty() && guard.cloud_api_key.is_some() {
            if let Some(k) = active_kind {
                out.push(k);
            }
        }
        Ok(out)
    }

    /// Updates or clears the legacy/active cloud AI API key in memory and the `0o600` sidecar.
    pub fn set_ai_cloud_api_key(&self, key: Option<&str>) -> Result<()> {
        let cleaned = key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        guard.cloud_api_key = cleaned.clone();
        if cleaned.is_none() {
            // Also clear active provider key if caller explicitly cleared via legacy method.
            guard.provider_api_keys.clear();
        }
        if let Some(path) = &self.ai_secret_path {
            write_secrets_file(path, &guard)?;
        }
        Ok(())
    }

    /// Updates or clears the API key for one cloud provider kind (`"openai"`,
    /// `"anthropic"`, `"gemini"`, `"openai_compat"`) in the `0o600` sidecar.
    pub fn set_ai_provider_api_key(&self, kind: &str, key: Option<&str>) -> Result<()> {
        let cleaned = key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let mut guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        match cleaned {
            Some(ref secret) => {
                guard
                    .provider_api_keys
                    .insert(kind.to_string(), secret.clone());
                guard.cloud_api_key = Some(secret.clone());
            }
            None => {
                guard.provider_api_keys.remove(kind);
                if guard.provider_api_keys.is_empty() {
                    guard.cloud_api_key = None;
                }
            }
        }
        if let Some(path) = &self.ai_secret_path {
            write_secrets_file(path, &guard)?;
        }
        Ok(())
    }

    /// Returns a clone of the stored OpenAI "Sign in with ChatGPT" state from the `0o600` sidecar.
    pub fn chatgpt_auth(&self) -> Result<ChatGptAuthStore> {
        let guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        Ok(guard.chatgpt.clone())
    }

    /// Atomically mutates the OpenAI "Sign in with ChatGPT" store and persists it to the `0o600` sidecar.
    pub fn update_chatgpt_auth<F, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(&mut ChatGptAuthStore) -> R,
    {
        let mut guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
        let res = f(&mut guard.chatgpt);
        if let Some(path) = &self.ai_secret_path {
            write_secrets_file(path, &guard)?;
        }
        Ok(res)
    }

    /// Ensures this Homestead has a persistent `urn:uuid:...` `ext_agent_host_id`
    /// saved in the `0o600` AI sidecar, reusing it across restarts and sign-ins.
    pub fn ensure_chatgpt_host_id(&self) -> Result<String> {
        let existing = {
            let guard = self.ai_secrets.lock().expect("ai secret lock poisoned");
            guard.chatgpt.ext_agent_host_id.clone()
        };
        if !existing.is_empty() {
            return Ok(existing);
        }
        let host_id = format!("urn:uuid:{}", random_uuid_v4());
        self.update_chatgpt_auth(|auth| {
            if auth.ext_agent_host_id.is_empty() {
                auth.ext_agent_host_id = host_id.clone();
            }
            auth.ext_agent_host_id.clone()
        })
    }

    /// Clears the in-memory AI secret cache and sidecar file (used after `restore_backup`
    /// so a restored store never inherits a prior instance's API keys or OAuth tokens).
    pub(crate) fn clear_ai_secret_after_restore(&self) {
        if let Some(path) = &self.ai_secret_path {
            let _ = std::fs::remove_file(path);
        }
        if let Ok(mut guard) = self.ai_secrets.lock() {
            *guard = AiSecrets::default();
        }
    }

    /// Migrates legacy `settings["steward"].model` (`this-computer` or
    /// `anthropic`) into Homestead-wide `ai_settings` (`fast` tier) when
    /// `ai_settings` has not been configured yet. Any legacy `api_key` is moved
    /// into the local secret store and scrubbed out of SQLite.
    pub fn migrate_legacy_steward_ai(&self) -> Result<bool> {
        if self.setting("ai_settings")?.is_some() {
            return Ok(false);
        }
        let Some(raw) = self.setting("steward")? else {
            return Ok(false);
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            return Ok(false);
        };
        let Some(model) = val.get("model").and_then(Value::as_object) else {
            return Ok(false);
        };
        let place = model.get("where").and_then(Value::as_str).unwrap_or("off");
        let name = model
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let url = model
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let api_key = model
            .get("api_key")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        match place {
            "this-computer" => {
                let base_url = if url.is_empty() {
                    "http://127.0.0.1:11434".to_string()
                } else {
                    url.trim_end_matches('/').to_string()
                };
                if !is_local_or_lan_url(&base_url) {
                    return Ok(false);
                }
                let model_name = if name.is_empty() {
                    "llama3.2".to_string()
                } else {
                    name.to_string()
                };
                let settings = AiSettings {
                    mode: "local".to_string(),
                    local_provider: Some(LocalProviderConfig {
                        kind: "ollama".to_string(),
                        base_url,
                    }),
                    cloud_provider: None,
                    tiers: TierMap {
                        fast: TierAssignment {
                            provider: "local".to_string(),
                            model: model_name,
                        },
                        smart: TierAssignment::default(),
                        vision: TierAssignment::default(),
                        embed: None,
                    },
                    ..AiSettings::default()
                };
                self.set_ai_settings(&settings, None)?;
                Ok(true)
            }
            "anthropic" => {
                let model_name = if name.is_empty() {
                    "claude-haiku-4-5".to_string()
                } else {
                    name.to_string()
                };
                let key_update = if api_key.is_empty() {
                    None
                } else {
                    Some(Some(api_key))
                };
                let settings = AiSettings {
                    mode: "cloud".to_string(),
                    local_provider: None,
                    cloud_provider: Some(CloudProviderConfig {
                        kind: "anthropic".to_string(),
                        auth_mode: default_auth_mode(),
                        base_url: None,
                        has_api_key: !api_key.is_empty(),
                    }),
                    tiers: TierMap {
                        fast: TierAssignment {
                            provider: "cloud".to_string(),
                            model: model_name,
                        },
                        smart: TierAssignment::default(),
                        vision: TierAssignment::default(),
                        embed: None,
                    },
                    ..AiSettings::default()
                };
                self.set_ai_settings(&settings, key_update)?;
                let conn = self.conn();
                scrub_legacy_steward_key_conn(&conn)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Loads Homestead-wide AI settings with `cloud_provider.has_api_key`
    /// computed dynamically from local secret storage. Lazily runs legacy
    /// Steward migration if `ai_settings` has not been stored yet.
    pub fn ai_settings(&self) -> Result<AiSettings> {
        if self.setting("ai_settings")?.is_none() {
            let _ = self.migrate_legacy_steward_ai();
        }
        let mut settings: AiSettings = self
            .setting("ai_settings")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Some(cloud) = &mut settings.cloud_provider {
            cloud.has_api_key = self.ai_provider_api_key(&cloud.kind)?.is_some();
        }
        Ok(settings)
    }

    /// Validates and persists non-secret `AiSettings` in SQLite and optionally
    /// updates the cloud AI API key in isolated secret storage.
    ///
    /// - `api_key_update == None`: preserve existing cloud API key
    /// - `api_key_update == Some(None)` or `Some(Some(""))`: clear existing key
    /// - `api_key_update == Some(Some(k))`: store `k` in `.ai-secrets` / memory
    pub fn set_ai_settings(
        &self,
        settings: &AiSettings,
        api_key_update: Option<Option<&str>>,
    ) -> Result<AiSettings> {
        let mut normalized = settings.clone();
        if let Some(local) = &mut normalized.local_provider {
            local.base_url = local.base_url.trim().trim_end_matches('/').to_string();
        }
        if let Some(cloud) = &mut normalized.cloud_provider {
            if cloud.auth_mode.trim().is_empty() {
                cloud.auth_mode = default_auth_mode();
            }
            cloud.base_url = cloud
                .base_url
                .as_deref()
                .map(|s| s.trim().trim_end_matches('/'))
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            // Never persist has_api_key=true as truth in SQLite; always compute live.
            cloud.has_api_key = false;
        }
        normalized.tiers.fast.model = normalized.tiers.fast.model.trim().to_string();
        normalized.tiers.smart.model = normalized.tiers.smart.model.trim().to_string();
        normalized.tiers.vision.model = normalized.tiers.vision.model.trim().to_string();
        if let Some(embed) = &mut normalized.tiers.embed {
            embed.model = embed.model.trim().to_string();
        }
        normalized.validate()?;

        if let Some(key_opt) = api_key_update {
            if let Some(cloud) = &normalized.cloud_provider {
                self.set_ai_provider_api_key(&cloud.kind, key_opt)?;
            } else {
                self.set_ai_cloud_api_key(key_opt)?;
            }
        }

        let json_str = serde_json::to_string(&normalized)
            .map_err(|e| Error::Internal(format!("can't serialize ai_settings: {e}")))?;
        self.put_setting("ai_settings", &json_str)?;

        if let Some(cloud) = &mut normalized.cloud_provider {
            cloud.has_api_key = self.ai_provider_api_key(&cloud.kind)?.is_some();
        }
        Ok(normalized)
    }

    /// Reads an app's AI policy, returning the default (`local_only: false`, no
    /// per-app overrides) if none has been stored yet.
    pub fn app_ai_policy(&self, app_id: &str) -> Result<AppAiPolicy> {
        let row: Option<(i64, Option<i64>, Option<i64>, String)> = self
            .conn()
            .query_row(
                "SELECT local_only, daily_call_limit, daily_token_limit, update_time
                 FROM app_ai_policies WHERE app_id = ?1",
                params![app_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(match row {
            Some((local_only, calls, tokens, update_time)) => AppAiPolicy {
                app_id: app_id.to_string(),
                local_only: local_only != 0,
                daily_call_limit: calls.and_then(|v| u32::try_from(v).ok()),
                daily_token_limit: tokens.and_then(|v| u64::try_from(v).ok()),
                update_time,
            },
            None => AppAiPolicy {
                app_id: app_id.to_string(),
                local_only: false,
                daily_call_limit: None,
                daily_token_limit: None,
                update_time: String::new(),
            },
        })
    }

    /// Seeds `app_ai_policies` for `app_id` if no row exists yet.
    pub fn init_app_ai_policy_if_absent(
        &self,
        app_id: &str,
        default_local_only: bool,
    ) -> Result<()> {
        let conn = self.conn();
        init_app_ai_policy_if_absent_conn(&conn, app_id, default_local_only)
    }

    /// Updates an app's AI privacy lock and/or per-app daily quota overrides.
    pub fn set_app_ai_policy(
        &self,
        app_id: &str,
        local_only: Option<bool>,
        daily_call_limit: Option<Option<u32>>,
        daily_token_limit: Option<Option<u64>>,
    ) -> Result<AppAiPolicy> {
        if daily_call_limit == Some(Some(0)) {
            return Err(Error::invalid("daily_call_limit must be at least 1"));
        }
        if daily_token_limit == Some(Some(0)) {
            return Err(Error::invalid("daily_token_limit must be at least 1"));
        }
        let mut policy = self.app_ai_policy(app_id)?;
        if let Some(lo) = local_only {
            policy.local_only = lo;
        }
        if let Some(calls) = daily_call_limit {
            policy.daily_call_limit = calls;
        }
        if let Some(tokens) = daily_token_limit {
            policy.daily_token_limit = tokens;
        }
        policy.update_time = timefmt::now();
        self.conn().execute(
            "INSERT INTO app_ai_policies (app_id, local_only, daily_call_limit, daily_token_limit, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (app_id) DO UPDATE SET
               local_only = excluded.local_only,
               daily_call_limit = excluded.daily_call_limit,
               daily_token_limit = excluded.daily_token_limit,
               update_time = excluded.update_time",
            params![
                policy.app_id,
                i64::from(policy.local_only),
                policy.daily_call_limit.map(i64::from),
                policy.daily_token_limit.map(|v| v as i64),
                policy.update_time,
            ],
        )?;
        Ok(policy)
    }

    /// Returns an app's AI usage counters for `utc_date` (`YYYY-MM-DD`).
    pub fn ai_usage_today(&self, app_id: &str, utc_date: &str) -> Result<AiUsageDaily> {
        let row: Option<(i64, i64, i64, String)> = self
            .conn()
            .query_row(
                "SELECT call_count, input_tokens, output_tokens, update_time
                 FROM ai_usage_daily WHERE app_id = ?1 AND utc_date = ?2",
                params![app_id, utc_date],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(match row {
            Some((calls, input, output, update_time)) => AiUsageDaily {
                app_id: app_id.to_string(),
                utc_date: utc_date.to_string(),
                call_count: u32::try_from(calls.max(0)).unwrap_or(u32::MAX),
                input_tokens: u64::try_from(input.max(0)).unwrap_or(0),
                output_tokens: u64::try_from(output.max(0)).unwrap_or(0),
                update_time,
            },
            None => AiUsageDaily {
                app_id: app_id.to_string(),
                utc_date: utc_date.to_string(),
                call_count: 0,
                input_tokens: 0,
                output_tokens: 0,
                update_time: String::new(),
            },
        })
    }

    /// Atomically checks daily call and optional token ceilings for `(app_id, utc_date)`
    /// and increments `call_count` by 1 if within budget. Returns remaining calls today.
    pub fn check_and_reserve_ai_quota(
        &self,
        app_id: &str,
        utc_date: &str,
        call_limit: u32,
        token_limit: Option<u64>,
    ) -> Result<u32> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let row: Option<(i64, i64, i64)> = tx
            .query_row(
                "SELECT call_count, input_tokens, output_tokens
                 FROM ai_usage_daily WHERE app_id = ?1 AND utc_date = ?2",
                params![app_id, utc_date],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (calls, in_tok, out_tok) = row.unwrap_or((0, 0, 0));
        let calls_u32 = u32::try_from(calls.max(0)).unwrap_or(u32::MAX);
        if calls_u32 >= call_limit {
            return Err(Error::ResourceExhausted(format!(
                "quota_exceeded: daily AI call limit ({call_limit}) reached for apps/{app_id}"
            )));
        }
        if let Some(tlim) = token_limit {
            let total_tokens = u64::try_from(in_tok.max(0))
                .unwrap_or(0)
                .saturating_add(u64::try_from(out_tok.max(0)).unwrap_or(0));
            if total_tokens >= tlim {
                return Err(Error::ResourceExhausted(format!(
                    "quota_exceeded: daily AI token limit ({tlim}) reached for apps/{app_id}"
                )));
            }
        }
        let now = timefmt::now();
        tx.execute(
            "INSERT INTO ai_usage_daily (app_id, utc_date, call_count, input_tokens, output_tokens, update_time)
             VALUES (?1, ?2, 1, 0, 0, ?3)
             ON CONFLICT (app_id, utc_date) DO UPDATE SET
               call_count = call_count + 1,
               update_time = excluded.update_time",
            params![app_id, utc_date, now],
        )?;
        tx.commit()?;
        Ok(call_limit.saturating_sub(calls_u32.saturating_add(1)))
    }

    /// Adds actual provider token usage for `(app_id, utc_date)` after a call finishes.
    pub fn add_ai_token_usage(
        &self,
        app_id: &str,
        utc_date: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Result<()> {
        if input_tokens == 0 && output_tokens == 0 {
            return Ok(());
        }
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO ai_usage_daily (app_id, utc_date, call_count, input_tokens, output_tokens, update_time)
             VALUES (?1, ?2, 0, ?3, ?4, ?5)
             ON CONFLICT (app_id, utc_date) DO UPDATE SET
               input_tokens = input_tokens + excluded.input_tokens,
               output_tokens = output_tokens + excluded.output_tokens,
               update_time = excluded.update_time",
            params![
                app_id,
                utc_date,
                input_tokens as i64,
                output_tokens as i64,
                now
            ],
        )?;
        Ok(())
    }

    /// Records an AI invocation in BOTH `ai_access_log` (detailed per-call metadata)
    /// and `access_log` (under `collection = "ai"`). Never stores raw prompts or API keys.
    #[allow(clippy::too_many_arguments)]
    pub fn log_ai_access(
        &self,
        actor: &str,
        tier: &str,
        provider_kind: &str,
        blob_count: u32,
        input_tokens: u64,
        output_tokens: u64,
        latency_ms: u64,
        outcome: &str,
    ) -> Result<()> {
        let now = timefmt::now();
        {
            let conn = self.conn();
            conn.execute(
                "INSERT INTO ai_access_log (time, actor, tier, provider_kind, blob_count, input_tokens, output_tokens, latency_ms, outcome)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    now,
                    actor,
                    tier,
                    provider_kind,
                    i64::from(blob_count),
                    input_tokens as i64,
                    output_tokens as i64,
                    latency_ms as i64,
                    outcome,
                ],
            )?;
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(KEEP_DAYS))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string();
            conn.execute("DELETE FROM ai_access_log WHERE time < ?1", params![cutoff])?;
        }
        self.log_access(actor, "ai", false)?;
        Ok(())
    }

    /// Lists detailed AI audit entries from the last `days` days, newest first.
    pub fn ai_access_log(&self, actor: Option<&str>, days: i64) -> Result<Vec<AiAuditEntry>> {
        let cutoff = (chrono::Utc::now() - chrono::Duration::days(days.max(1)))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT seq, time, actor, tier, provider_kind, blob_count, input_tokens, output_tokens, latency_ms, outcome
             FROM ai_access_log
             WHERE time >= ?1 AND (?2 IS NULL OR actor = ?2)
             ORDER BY seq DESC LIMIT 500",
        )?;
        let rows = stmt.query_map(params![cutoff, actor], |r| {
            Ok(AiAuditEntry {
                seq: r.get(0)?,
                time: r.get(1)?,
                actor: r.get(2)?,
                tier: r.get(3)?,
                provider_kind: r.get(4)?,
                blob_count: u32::try_from(r.get::<i64>(5)?.max(0)).unwrap_or(0),
                input_tokens: u64::try_from(r.get::<i64>(6)?.max(0)).unwrap_or(0),
                output_tokens: u64::try_from(r.get::<i64>(7)?.max(0)).unwrap_or(0),
                latency_ms: u64::try_from(r.get::<i64>(8)?.max(0)).unwrap_or(0),
                outcome: r.get(9)?,
            })
        })?;
        rows.collect::<std::result::Result<_, _>>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_or_lan_url_validation() {
        for good in [
            "http://127.0.0.1:11434",
            "http://localhost:11434",
            "http://[::1]:1234",
            "http://10.0.0.5:11434",
            "http://172.16.0.10:11434",
            "http://172.31.255.254:11434",
            "http://192.168.1.42:11434",
            "http://mac-mini.local:11434",
            "https://mac-mini.local:11434",
        ] {
            assert!(is_local_or_lan_url(good), "should allow {good}");
        }
        for bad in [
            "https://api.openai.com/v1",
            "https://example.com",
            "http://8.8.8.8:11434",
            "http://172.15.0.1:11434",
            "http://172.32.0.1:11434",
            "http://169.254.169.254/latest",
            "http://user:pass@127.0.0.1:11434",
            "ftp://127.0.0.1:11434",
            "http://.local:11434",
        ] {
            assert!(!is_local_or_lan_url(bad), "should reject {bad}");
        }
    }

    #[test]
    fn settings_persistence_and_secret_isolation_across_backups() {
        let dir = std::env::temp_dir().join(format!("homestead-ai-test-{}", crate::ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("homestead.db");
        let store = Store::open(&db_path).unwrap();

        let initial = store.ai_settings().unwrap();
        assert_eq!(initial.mode, "off");

        let cfg = AiSettings {
            mode: "hybrid".into(),
            local_provider: Some(LocalProviderConfig {
                kind: "ollama".into(),
                base_url: "http://127.0.0.1:11434/".into(),
            }),
            cloud_provider: Some(CloudProviderConfig {
                kind: "anthropic".into(),
                auth_mode: default_auth_mode(),
                base_url: None,
                has_api_key: false,
            }),
            tiers: TierMap {
                fast: TierAssignment {
                    provider: "local".into(),
                    model: "llama3.2".into(),
                },
                smart: TierAssignment {
                    provider: "cloud".into(),
                    model: "claude-sonnet-4-5".into(),
                },
                vision: TierAssignment::default(),
                embed: None,
            },
            ..AiSettings::default()
        };
        let saved = store
            .set_ai_settings(&cfg, Some(Some("sk-ant-super-secret-123")))
            .unwrap();
        assert_eq!(
            saved.local_provider.as_ref().unwrap().base_url,
            "http://127.0.0.1:11434"
        );
        assert!(saved.cloud_provider.as_ref().unwrap().has_api_key);
        assert_eq!(
            store.ai_cloud_api_key().unwrap().as_deref(),
            Some("sk-ant-super-secret-123")
        );

        // Sidecar file exists with 0o600 and is NOT inside SQLite.
        let secret_file = dir.join("homestead.db.ai-secrets");
        assert!(secret_file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&secret_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let raw_sql = store.setting("ai_settings").unwrap().unwrap();
        assert!(!raw_sql.contains("sk-ant-super-secret-123"));

        // Preserving key on update when api_key_update is None
        let saved2 = store.set_ai_settings(&cfg, None).unwrap();
        assert!(saved2.cloud_provider.as_ref().unwrap().has_api_key);

        // Re-opening store loads secret from sidecar
        let reopened = Store::open(&db_path).unwrap();
        assert!(reopened
            .ai_settings()
            .unwrap()
            .cloud_provider
            .unwrap()
            .has_api_key);
        assert_eq!(
            reopened.ai_cloud_api_key().unwrap().as_deref(),
            Some("sk-ant-super-secret-123")
        );

        // Backup + restore MUST NOT include cloud API key
        let recovery = store.create_recovery_key().unwrap();
        let mut backup_buf = Vec::new();
        store.write_backup(&mut backup_buf).unwrap();

        let restored = Store::open_in_memory().unwrap();
        restored
            .restore_backup(&mut &backup_buf[..], &recovery)
            .unwrap();
        let restored_cfg = restored.ai_settings().unwrap();
        assert_eq!(restored_cfg.mode, "hybrid");
        assert!(!restored_cfg.cloud_provider.unwrap().has_api_key);
        assert_eq!(restored.ai_cloud_api_key().unwrap(), None);

        // Clearing key removes sidecar
        let cleared = store.set_ai_settings(&cfg, Some(Some(""))).unwrap();
        assert!(!cleared.cloud_provider.unwrap().has_api_key);
        assert!(!secret_file.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_steward_local_and_anthropic_settings() {
        // 1. Legacy local
        let s1 = Store::open_in_memory().unwrap();
        s1.put_setting(
            "steward",
            &json!({
                "enabled": true,
                "model": { "where": "this-computer", "url": "http://127.0.0.1:11434", "name": "qwen2.5" }
            })
            .to_string(),
        )
        .unwrap();
        assert!(s1.migrate_legacy_steward_ai().unwrap());
        let ai1 = s1.ai_settings().unwrap();
        assert_eq!(ai1.mode, "local");
        assert_eq!(ai1.tiers.fast.provider, "local");
        assert_eq!(ai1.tiers.fast.model, "qwen2.5");
        assert_eq!(
            ai1.local_provider.unwrap().base_url,
            "http://127.0.0.1:11434"
        );
        // Second call is a no-op
        assert!(!s1.migrate_legacy_steward_ai().unwrap());

        // 2. Legacy Anthropic moves key out of SQLite into secret store and scrubs SQLite
        let s2 = Store::open_in_memory().unwrap();
        s2.put_setting(
            "steward",
            &json!({
                "enabled": true,
                "model": {
                    "where": "anthropic",
                    "name": "claude-haiku-4-5",
                    "api_key": "sk-ant-legacy-999"
                }
            })
            .to_string(),
        )
        .unwrap();
        let ai2 = s2.ai_settings().unwrap();
        assert_eq!(ai2.mode, "cloud");
        assert_eq!(ai2.tiers.fast.provider, "cloud");
        assert_eq!(ai2.tiers.fast.model, "claude-haiku-4-5");
        assert!(ai2.cloud_provider.unwrap().has_api_key);
        assert_eq!(
            s2.ai_cloud_api_key().unwrap().as_deref(),
            Some("sk-ant-legacy-999")
        );
        let scrubbed = s2.setting("steward").unwrap().unwrap();
        assert!(!scrubbed.contains("sk-ant-legacy-999"));
    }

    #[test]
    fn per_app_policies_and_daily_quotas_with_utc_reset() {
        let store = Store::open_in_memory().unwrap();
        let def = store.app_ai_policy("grocery-list").unwrap();
        assert!(!def.local_only);
        assert_eq!(def.daily_call_limit, None);

        store
            .init_app_ai_policy_if_absent("receipt-scanner", true)
            .unwrap();
        // Second init does not overwrite admin choice
        store
            .set_app_ai_policy("receipt-scanner", Some(false), Some(Some(2)), Some(Some(500)))
            .unwrap();
        store
            .init_app_ai_policy_if_absent("receipt-scanner", true)
            .unwrap();
        let pol = store.app_ai_policy("receipt-scanner").unwrap();
        assert!(!pol.local_only);
        assert_eq!(pol.daily_call_limit, Some(2));
        assert_eq!(pol.daily_token_limit, Some(500));

        // Atomic call limit enforcement
        assert_eq!(
            store
                .check_and_reserve_ai_quota("receipt-scanner", "2026-11-23", 2, Some(500))
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .check_and_reserve_ai_quota("receipt-scanner", "2026-11-23", 2, Some(500))
                .unwrap(),
            0
        );
        let err = store
            .check_and_reserve_ai_quota("receipt-scanner", "2026-11-23", 2, Some(500))
            .unwrap_err();
        assert!(matches!(err, Error::ResourceExhausted(_)));

        // Next UTC day resets automatically
        assert_eq!(
            store
                .check_and_reserve_ai_quota("receipt-scanner", "2026-11-24", 2, Some(500))
                .unwrap(),
            1
        );
        // Token ceiling enforcement
        store
            .add_ai_token_usage("receipt-scanner", "2026-11-24", 300, 250)
            .unwrap();
        let tok_err = store
            .check_and_reserve_ai_quota("receipt-scanner", "2026-11-24", 2, Some(500))
            .unwrap_err();
        assert!(matches!(tok_err, Error::ResourceExhausted(_)));

        // Dual audit logging (ai_access_log + access_log)
        store
            .log_ai_access("apps/receipt-scanner", "vision", "local", 1, 100, 50, 42, "ok")
            .unwrap();
        let ai_logs = store.ai_access_log(Some("apps/receipt-scanner"), 7).unwrap();
        assert_eq!(ai_logs.len(), 1);
        assert_eq!(ai_logs[0].tier, "vision");
        assert_eq!(ai_logs[0].blob_count, 1);
        let access_logs = store.access_log(Some("apps/receipt-scanner"), 7).unwrap();
        assert!(access_logs.iter().any(|e| e.collection == "ai" && e.reads == 1));
    }
}

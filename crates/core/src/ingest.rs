//! One-way plugin ingestion system: Source manifests (`kind: "source"`),
//! universal `IngestItem` envelopes, Pipeline configuration & ledger, sync run
//! history, and `0o600` sidecar secret storage (`<db>.source-secrets`).
//!
//! Sources are strictly **inward-only**: they talk only to declared allowlisted
//! HTTPS hosts, a single admin-picked local folder, or an inbound write-only
//! webhook, and emit `IngestItem`s into the Hub Pipeline Ledger. They have zero
//! read access to household collections or blobs, and their credentials never
//! enter SQLite or `.hsbackup` snapshots.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::Path;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::app::{bundle_digest, check_file_path, check_semver, parse_schedule, version_key, Files};
use crate::steward::Note;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS sources (
    id              TEXT PRIMARY KEY,
    display_name    TEXT NOT NULL,
    current_version TEXT,
    uninstalled     INTEGER NOT NULL DEFAULT 0,
    create_time     TEXT NOT NULL,
    update_time     TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS source_versions (
    source_id   TEXT NOT NULL,
    version     TEXT NOT NULL,
    manifest    TEXT NOT NULL,
    digest      TEXT NOT NULL,
    signature   TEXT NOT NULL,
    installer   TEXT NOT NULL,
    create_time TEXT NOT NULL,
    PRIMARY KEY (source_id, version)
);
CREATE TABLE IF NOT EXISTS source_files (
    source_id TEXT NOT NULL,
    version   TEXT NOT NULL,
    path      TEXT NOT NULL,
    content   BLOB NOT NULL,
    PRIMARY KEY (source_id, version, path)
);
CREATE TABLE IF NOT EXISTS pipelines (
    id                    TEXT PRIMARY KEY,
    display_name          TEXT NOT NULL,
    source_id             TEXT NOT NULL,
    target_app_id         TEXT NOT NULL,
    intake_handler_id     TEXT NOT NULL,
    config_json           TEXT NOT NULL DEFAULT '{}',
    defaults_json         TEXT NOT NULL DEFAULT '{}',
    folder_path           TEXT,
    enabled               INTEGER NOT NULL DEFAULT 0,
    drop_key_hash         TEXT,
    schedule_override     TEXT,
    last_run_time         TEXT,
    last_run_status       TEXT,
    last_run_summary_json TEXT,
    create_time           TEXT NOT NULL,
    update_time           TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pipelines_by_source ON pipelines (source_id);
CREATE INDEX IF NOT EXISTS pipelines_by_target ON pipelines (target_app_id);
CREATE TABLE IF NOT EXISTS source_state (
    pipeline_id TEXT PRIMARY KEY,
    values_json TEXT NOT NULL DEFAULT '{}',
    update_time TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS source_runs (
    id                   TEXT PRIMARY KEY,
    pipeline_id          TEXT NOT NULL,
    trigger_kind         TEXT NOT NULL,
    state                TEXT NOT NULL,
    started_time         TEXT NOT NULL,
    finished_time        TEXT,
    imported_count       INTEGER NOT NULL DEFAULT 0,
    updated_count        INTEGER NOT NULL DEFAULT 0,
    skipped_count        INTEGER NOT NULL DEFAULT 0,
    deleted_count        INTEGER NOT NULL DEFAULT 0,
    failed_count         INTEGER NOT NULL DEFAULT 0,
    logs_json            TEXT NOT NULL DEFAULT '[]',
    error                TEXT,
    created_records_json TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX IF NOT EXISTS source_runs_by_pipeline ON source_runs (pipeline_id, started_time DESC);
CREATE TABLE IF NOT EXISTS ingested_items (
    pipeline_id    TEXT NOT NULL,
    external_id    TEXT NOT NULL,
    content_hash   TEXT NOT NULL,
    kind           TEXT NOT NULL,
    status         TEXT NOT NULL,
    records_json   TEXT NOT NULL DEFAULT '[]',
    last_item_json TEXT,
    last_run_id    TEXT,
    error          TEXT,
    create_time    TEXT NOT NULL,
    update_time    TEXT NOT NULL,
    PRIMARY KEY (pipeline_id, external_id)
);
CREATE INDEX IF NOT EXISTS ingested_items_by_status ON ingested_items (pipeline_id, status);
"#;

pub const MAX_SOURCE_STATE_BYTES: usize = 256 * 1024;
pub const MAX_INGEST_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_WEBHOOK_BODY_BYTES: usize = 50 * 1024 * 1024;
pub const DEFAULT_WEBHOOK_BODY_BYTES: usize = 25 * 1024 * 1024;
pub const DEFAULT_WATCH_SETTLE_MS: u64 = 1500;
const KEEP_RUNS_PER_PIPELINE: i64 = 100;

fn default_source_kind() -> String {
    "source".to_string()
}

fn default_webhook_max_bytes() -> usize {
    DEFAULT_WEBHOOK_BODY_BYTES
}

fn default_watch_settle_ms() -> u64 {
    DEFAULT_WATCH_SETTLE_MS
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceManifest {
    pub manifest_version: u32,
    #[serde(default = "default_source_kind")]
    pub kind: String,
    pub id: String,
    pub display_name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub capabilities: SourceCapabilities,
    #[serde(default)]
    pub config: Vec<SourceConfigField>,
    #[serde(default)]
    pub emits: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<SourceTrigger>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct SourceCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<SourceAuthSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs: Option<FsCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook: Option<WebhookCapability>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkCapability {
    pub allow: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AuthInjectSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query_param: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceAuthSpec {
    /// `"none" | "api_key" | "basic" | "oauth2"`
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorize_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inject: Option<AuthInjectSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FsCapability {
    /// `"read" | "read_and_archive"`
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct WebhookCapability {
    #[serde(default = "default_webhook_max_bytes")]
    pub max_body_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SourceConfigField {
    pub name: String,
    /// `"string" | "number" | "bool" | "enum" | "string_list"`
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceTrigger {
    Schedule {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        every: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cron: Option<String>,
        handler: String,
    },
    Watch {
        #[serde(default = "default_watch_settle_ms")]
        settle_ms: u64,
        handler: String,
    },
    Webhook {
        handler: String,
    },
}

impl SourceTrigger {
    pub fn handler_file(&self) -> &str {
        match self {
            SourceTrigger::Schedule { handler, .. }
            | SourceTrigger::Watch { handler, .. }
            | SourceTrigger::Webhook { handler } => handler,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            SourceTrigger::Schedule { .. } => "schedule",
            SourceTrigger::Watch { .. } => "watch",
            SourceTrigger::Webhook { .. } => "webhook",
        }
    }
}

/// Parses a human interval like `"5m"`, `"15m"`, `"1h"`, `"6h"`, `"24h"` into seconds.
pub fn parse_interval_seconds(raw: &str) -> Result<u64> {
    let s = raw.trim();
    if s.len() < 2 {
        return Err(Error::invalid(format!(
            "schedule interval \"{raw}\" must look like 15m, 1h, or 24h"
        )));
    }
    let (num_str, unit) = s.split_at(s.len() - 1);
    let n: u64 = num_str
        .parse()
        .map_err(|_| Error::invalid(format!("invalid schedule interval \"{raw}\"")))?;
    if n == 0 {
        return Err(Error::invalid("schedule interval must be greater than 0"));
    }
    let secs = match unit {
        "m" => n.saturating_mul(60),
        "h" => n.saturating_mul(3600),
        "d" => n.saturating_mul(86_400),
        _ => {
            return Err(Error::invalid(format!(
                "schedule interval \"{raw}\" must end in m, h, or d"
            )));
        }
    };
    if secs < 60 {
        return Err(Error::invalid("schedule interval must be at least 1m"));
    }
    Ok(secs)
}

/// Validates an allowed HTTPS hostname in `capabilities.network.allow`.
pub fn validate_allowed_host(host: &str) -> Result<()> {
    let h = host.trim();
    if h.is_empty() || h.len() > 253 {
        return Err(Error::invalid(format!(
            "network.allow host \"{host}\" is invalid"
        )));
    }
    if h != h.to_ascii_lowercase() {
        return Err(Error::invalid(format!(
            "network.allow host \"{host}\" must be lowercase"
        )));
    }
    if h.contains('*')
        || h.contains("://")
        || h.contains('/')
        || h.contains(':')
        || h.contains('?')
        || h.contains('#')
        || h.contains('@')
        || h.chars().any(char::is_whitespace)
    {
        return Err(Error::invalid(format!(
            "network.allow host \"{host}\" must be an exact hostname (no wildcards, schemes, ports, or paths)"
        )));
    }
    if h.parse::<IpAddr>().is_ok() {
        return Err(Error::invalid(format!(
            "network.allow host \"{host}\" cannot be an IP literal"
        )));
    }
    if h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".home.arpa")
        || !h.contains('.')
    {
        return Err(Error::invalid(format!(
            "network.allow host \"{host}\" cannot target local or non-public hostnames"
        )));
    }
    for label in h.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(Error::invalid(format!(
                "network.allow host \"{host}\" contains an invalid DNS label"
            )));
        }
    }
    Ok(())
}

fn validate_https_url(field: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err(Error::invalid(format!("{field} must be an https:// URL")));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
    validate_allowed_host(&host)?;
    Ok(host)
}

fn is_valid_envelope_kind(kind: &str) -> bool {
    !kind.is_empty()
        && kind.len() <= 32
        && kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl SourceManifest {
    pub fn parse(bytes: &[u8]) -> Result<SourceManifest> {
        serde_json::from_slice(bytes)
            .map_err(|e| Error::invalid(format!("source manifest.json isn't valid: {e}")))
    }

    pub fn validate(&self, files: &Files) -> Result<()> {
        if self.manifest_version != 1 {
            return Err(Error::invalid("manifest_version must be 1"));
        }
        if self.kind != "source" {
            return Err(Error::invalid("source manifest kind must be \"source\""));
        }
        ids::validate(&self.id)?;
        if self.display_name.trim().is_empty() || self.display_name.len() > 80 {
            return Err(Error::invalid("display_name must be 1-80 characters"));
        }
        check_semver(&self.version)?;

        if let Some(net) = &self.capabilities.network {
            if net.allow.is_empty() {
                return Err(Error::invalid(
                    "capabilities.network.allow must list at least one hostname",
                ));
            }
            let mut seen_hosts = BTreeSet::new();
            for host in &net.allow {
                validate_allowed_host(host)?;
                if !seen_hosts.insert(host.as_str()) {
                    return Err(Error::invalid(format!(
                        "capabilities.network.allow lists \"{host}\" more than once"
                    )));
                }
            }
        }

        if let Some(auth) = &self.capabilities.auth {
            if !matches!(auth.kind.as_str(), "none" | "api_key" | "basic" | "oauth2") {
                return Err(Error::invalid(format!(
                    "capabilities.auth.kind \"{}\" must be none, api_key, basic, or oauth2",
                    auth.kind
                )));
            }
            if auth.kind != "none" && self.capabilities.network.is_none() {
                return Err(Error::invalid(
                    "capabilities.auth requires capabilities.network.allow",
                ));
            }
            if auth.kind == "oauth2" {
                let auth_url = auth
                    .authorize_url
                    .as_deref()
                    .ok_or_else(|| Error::invalid("oauth2 auth requires authorize_url"))?;
                let tok_url = auth
                    .token_url
                    .as_deref()
                    .ok_or_else(|| Error::invalid("oauth2 auth requires token_url"))?;
                validate_https_url("capabilities.auth.authorize_url", auth_url)?;
                validate_https_url("capabilities.auth.token_url", tok_url)?;
            }
            if let Some(inj) = &auth.inject {
                if inj.header.is_none() && inj.query_param.is_none() {
                    return Err(Error::invalid(
                        "capabilities.auth.inject must specify header or query_param",
                    ));
                }
            }
        }

        if let Some(fs) = &self.capabilities.fs {
            if !matches!(fs.mode.as_str(), "read" | "read_and_archive") {
                return Err(Error::invalid(format!(
                    "capabilities.fs.mode \"{}\" must be read or read_and_archive",
                    fs.mode
                )));
            }
        }

        if let Some(wh) = &self.capabilities.webhook {
            if wh.max_body_bytes == 0 || wh.max_body_bytes > MAX_WEBHOOK_BODY_BYTES {
                return Err(Error::invalid(format!(
                    "capabilities.webhook.max_body_bytes must be between 1 and {MAX_WEBHOOK_BODY_BYTES}"
                )));
            }
        }

        let mut seen_cfg = BTreeSet::new();
        for field in &self.config {
            if !crate::schema::is_identifier(&field.name) {
                return Err(Error::invalid(format!(
                    "config field \"{}\" must be a lowercase snake_case identifier",
                    field.name
                )));
            }
            if !seen_cfg.insert(field.name.as_str()) {
                return Err(Error::invalid(format!(
                    "config field \"{}\" is declared more than once",
                    field.name
                )));
            }
            if !matches!(
                field.kind.as_str(),
                "string" | "number" | "bool" | "enum" | "string_list"
            ) {
                return Err(Error::invalid(format!(
                    "config field \"{}\" has unsupported kind \"{}\"",
                    field.name, field.kind
                )));
            }
            if field.kind == "enum" && field.values.is_empty() {
                return Err(Error::invalid(format!(
                    "enum config field \"{}\" must list allowed values",
                    field.name
                )));
            }
        }

        if self.emits.is_empty() {
            return Err(Error::invalid(
                "source manifest must declare at least one emitted kind in emits",
            ));
        }
        let mut seen_emits = BTreeSet::new();
        for kind in &self.emits {
            if !is_valid_envelope_kind(kind) {
                return Err(Error::invalid(format!(
                    "emits kind \"{kind}\" must be 1-32 lowercase letters, digits, _ or -"
                )));
            }
            if !seen_emits.insert(kind.as_str()) {
                return Err(Error::invalid(format!(
                    "emits lists \"{kind}\" more than once"
                )));
            }
        }

        for path in files.keys() {
            check_file_path(path)?;
        }

        if self.triggers.is_empty() {
            return Err(Error::invalid(
                "source manifest must declare at least one trigger",
            ));
        }
        for trigger in &self.triggers {
            let handler = trigger.handler_file();
            check_file_path(handler)?;
            if !handler.ends_with(".js") {
                return Err(Error::invalid(format!(
                    "source handler \"{handler}\" must be a .js file"
                )));
            }
            if !files.contains_key(handler) {
                return Err(Error::invalid(format!(
                    "source handler \"{handler}\" isn't in the bundle"
                )));
            }
            match trigger {
                SourceTrigger::Schedule { every, cron, .. } => match (every, cron) {
                    (Some(interval), None) => {
                        parse_interval_seconds(interval)?;
                    }
                    (None, Some(expr)) => {
                        parse_schedule(expr)?;
                    }
                    _ => {
                        return Err(Error::invalid(
                            "schedule trigger must specify exactly one of \"every\" or \"cron\"",
                        ));
                    }
                },
                SourceTrigger::Watch { settle_ms, .. } => {
                    if self.capabilities.fs.is_none() {
                        return Err(Error::invalid(
                            "watch trigger requires capabilities.fs to be declared",
                        ));
                    }
                    if *settle_ms < 250 || *settle_ms > 30_000 {
                        return Err(Error::invalid(
                            "watch trigger settle_ms must be between 250 and 30000",
                        ));
                    }
                }
                SourceTrigger::Webhook { .. } => {
                    if self.capabilities.webhook.is_none() {
                        return Err(Error::invalid(
                            "webhook trigger requires capabilities.webhook to be declared",
                        ));
                    }
                }
            }
        }

        Ok(())
    }

    /// Plain-language summary of what external access this source asks for.
    pub fn capability_summary(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(net) = &self.capabilities.network {
            out.push(format!(
                "Connect over HTTPS only to: {}",
                net.allow.join(", ")
            ));
        }
        if let Some(auth) = &self.capabilities.auth {
            match auth.kind.as_str() {
                "oauth2" => out.push(format!(
                    "Sign in via OAuth ({})",
                    auth.provider.as_deref().unwrap_or("external service")
                )),
                "api_key" => out.push("Use an API key you configure (never shown to plugin code)".into()),
                "basic" => out.push("Use a username and password you configure".into()),
                _ => {}
            }
        }
        if let Some(fs) = &self.capabilities.fs {
            if fs.mode == "read_and_archive" {
                out.push("Watch one folder you choose and optionally move imported files into an archive subfolder".into());
            } else {
                out.push("Read files from one folder you choose".into());
            }
        }
        if self.capabilities.webhook.is_some() {
            out.push("Accept write-only uploads via a Drop Key you generate".into());
        }
        out.push("One-way only: cannot read any of your Homestead records or files".into());
        out
    }
}

/// Validates a source bundle (`manifest.json` + files) and returns the parsed manifest.
pub fn parse_and_validate_source_bundle(files: &Files) -> Result<SourceManifest> {
    let bytes = files
        .get("manifest.json")
        .ok_or_else(|| Error::invalid("source bundle needs a manifest.json"))?;
    let manifest = SourceManifest::parse(bytes)?;
    manifest.validate(files)?;
    Ok(manifest)
}

// ---------------------------------------------------------------------------
// Universal IngestItem Envelope
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IngestBlob {
    pub blob: String,
    #[serde(default = "default_blob_role")]
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Optional hub-enriched preprocessing fields (populated before intake delivery).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extracted_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normalized_image_blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_count: Option<u32>,
}

fn default_blob_role() -> String {
    "primary".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct IngestHints {
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IngestItem {
    pub external_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub blobs: Vec<IngestBlob>,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default)]
    pub hints: IngestHints,
}

impl IngestItem {
    pub fn validate(&self) -> Result<()> {
        let ext = self.external_id.trim();
        if ext.is_empty() || ext.len() > 256 {
            return Err(Error::invalid(
                "ingest item external_id must be 1-256 characters",
            ));
        }
        if !is_valid_envelope_kind(&self.kind) {
            return Err(Error::invalid(format!(
                "ingest item kind \"{}\" must be 1-32 lowercase letters, digits, _ or -",
                self.kind
            )));
        }
        if let Some(t) = &self.text {
            if t.len() > MAX_INGEST_TEXT_BYTES {
                return Err(Error::invalid(format!(
                    "ingest item text exceeds {MAX_INGEST_TEXT_BYTES} byte limit"
                )));
            }
        }
        if let Some(ts) = &self.occurred_time {
            timefmt::normalize(ts)?;
        }
        if !self.data.is_null() && !self.data.is_object() {
            return Err(Error::invalid("ingest item data must be a JSON object"));
        }
        for b in &self.blobs {
            if !b.blob.starts_with("blobs/") {
                return Err(Error::invalid(format!(
                    "ingest item blob \"{}\" must start with blobs/",
                    b.blob
                )));
            }
            if !matches!(
                b.role.as_str(),
                "primary" | "attachment" | "original" | "thumbnail"
            ) {
                return Err(Error::invalid(format!(
                    "ingest item blob role \"{}\" must be primary, attachment, original, or thumbnail",
                    b.role
                )));
            }
        }
        Ok(())
    }

    /// Computes a deterministic SHA-256 hash of the item content for idempotency diffing.
    pub fn compute_content_hash(&self) -> String {
        if let Some(h) = self
            .content_hash
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return h.to_string();
        }
        let canonical = json!({
            "kind": self.kind,
            "occurred_time": self.occurred_time,
            "title": self.title,
            "text": self.text,
            "blobs": self.blobs.iter().map(|b| (&b.blob, &b.role, &b.file_name, &b.mime_type)).collect::<Vec<_>>(),
            "data": self.data,
            "group_key": self.group_key,
            "source_url": self.source_url,
            "hints": self.hints,
        });
        let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
        let digest = Sha256::digest(&bytes);
        format!(
            "sha256:{}",
            digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
        )
    }
}

// ---------------------------------------------------------------------------
// Secret Sidecar (`<db>.source-secrets`, `0o600`, excluded from backups)
// ---------------------------------------------------------------------------

/// Per-pipeline external credentials stored strictly outside SQLite and `.hsbackup`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SourceSecrets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basic_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basic_password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_secret: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_refresh_token: Option<String>,
    /// Unix timestamp (seconds) when `oauth_access_token` expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_expires_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_account_label: Option<String>,
}

impl SourceSecrets {
    pub fn is_empty(&self) -> bool {
        let none_or_blank = |opt: &Option<String>| {
            opt.as_deref().map(str::trim).is_none_or(str::is_empty)
        };
        none_or_blank(&self.api_key)
            && none_or_blank(&self.basic_username)
            && none_or_blank(&self.basic_password)
            && none_or_blank(&self.oauth_client_id)
            && none_or_blank(&self.oauth_client_secret)
            && none_or_blank(&self.oauth_access_token)
            && none_or_blank(&self.oauth_refresh_token)
            && none_or_blank(&self.oauth_account_label)
    }

    pub fn redacted_status(&self) -> SourceAuthStatus {
        let present = |opt: &Option<String>| {
            opt.as_deref().map(str::trim).is_some_and(|s| !s.is_empty())
        };
        let has_api_key = present(&self.api_key);
        let has_basic = present(&self.basic_username) && present(&self.basic_password);
        let has_oauth_client = present(&self.oauth_client_id);
        let oauth_connected =
            present(&self.oauth_access_token) || present(&self.oauth_refresh_token);
        SourceAuthStatus {
            configured: has_api_key || has_basic || oauth_connected,
            connected: oauth_connected,
            has_api_key,
            has_basic,
            has_oauth_client,
            account_label: self.oauth_account_label.clone(),
        }
    }
}

/// Redacted auth status safe for API responses (never contains raw secrets).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SourceAuthStatus {
    pub configured: bool,
    pub connected: bool,
    pub has_api_key: bool,
    pub has_basic: bool,
    pub has_oauth_client: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
}

/// Patch object accepted by `PATCH /v1/pipelines/{id}/secrets`.
/// `Some(Some(val))` sets, `Some(None)` clears, `None` leaves unchanged.
#[derive(Debug, Clone, Default)]
pub struct SourceSecretsPatch {
    pub api_key: Option<Option<String>>,
    pub basic_username: Option<Option<String>>,
    pub basic_password: Option<Option<String>>,
    pub oauth_client_id: Option<Option<String>>,
    pub oauth_client_secret: Option<Option<String>>,
    pub oauth_access_token: Option<Option<String>>,
    pub oauth_refresh_token: Option<Option<String>>,
    pub oauth_expires_at: Option<Option<i64>>,
    pub oauth_account_label: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub(crate) struct SourceSecretsStore {
    #[serde(default)]
    pub pipelines: BTreeMap<String, SourceSecrets>,
}

impl SourceSecretsStore {
    pub fn is_empty(&self) -> bool {
        self.pipelines.is_empty()
    }
}

pub(crate) fn read_source_secrets_file(path: &Path) -> SourceSecretsStore {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return SourceSecretsStore::default();
    };
    serde_json::from_str::<SourceSecretsStore>(&raw).unwrap_or_default()
}

fn write_source_secrets_file(path: &Path, secrets: &SourceSecretsStore) -> Result<()> {
    if secrets.is_empty() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(Error::Internal(format!("can't clear source secrets: {e}")));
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
        .map_err(|e| Error::Internal(format!("can't serialize source secrets: {e}")))?;
    let tmp = path.with_extension(format!("source-secrets.tmp.{}", ids::random(8)));
    std::fs::write(&tmp, payload.as_bytes())
        .map_err(|e| Error::Internal(format!("can't write source secrets: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| Error::Internal(format!("can't chmod source secrets: {e}")))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| Error::Internal(format!("can't save source secrets: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Stored Entities (API views)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstalledSource {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub manifest: SourceManifest,
    pub digest: String,
    pub signature: String,
    pub versions: Vec<String>,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SourceInstallPreview {
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub current_version: Option<String>,
    pub upgrade: bool,
    pub digest: String,
    pub emits: Vec<String>,
    pub capabilities: SourceCapabilities,
    pub capability_summary: Vec<String>,
    pub config: Vec<SourceConfigField>,
    pub review: Vec<Note>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Pipeline {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub source_id: String,
    pub target_app_id: String,
    pub intake_handler_id: String,
    pub config: Value,
    pub defaults: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_path: Option<String>,
    pub enabled: bool,
    pub has_drop_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schedule_override: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_summary: Option<Value>,
    pub auth_status: SourceAuthStatus,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NewPipeline {
    pub display_name: String,
    pub source_id: String,
    pub target_app_id: String,
    pub intake_handler_id: String,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub defaults: Value,
    #[serde(default)]
    pub folder_path: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub schedule_override: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UpdatePipeline {
    pub display_name: Option<String>,
    pub config: Option<Value>,
    pub defaults: Option<Value>,
    pub folder_path: Option<Option<String>>,
    pub enabled: Option<bool>,
    pub schedule_override: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceRun {
    pub path: String,
    pub id: String,
    pub pipeline_id: String,
    pub trigger_kind: String,
    pub state: String,
    pub started_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_time: Option<String>,
    pub imported_count: i64,
    pub updated_count: i64,
    pub skipped_count: i64,
    pub deleted_count: i64,
    pub failed_count: i64,
    pub logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_records: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FinishSourceRun {
    pub state: String,
    pub imported_count: i64,
    pub updated_count: i64,
    pub skipped_count: i64,
    pub deleted_count: i64,
    pub failed_count: i64,
    pub logs: Vec<String>,
    pub error: Option<String>,
    pub created_records: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IngestedItemRecord {
    pub pipeline_id: String,
    pub external_id: String,
    pub content_hash: String,
    pub kind: String,
    pub status: String,
    pub records: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_item: Option<IngestItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub create_time: String,
    pub update_time: String,
}

fn sha256_hex(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn validate_config_values(manifest: &SourceManifest, config: &Value) -> Result<Value> {
    let mut out = Map::new();
    let provided = match config {
        Value::Null => Map::new(),
        Value::Object(m) => m.clone(),
        _ => return Err(Error::invalid("pipeline config must be a JSON object")),
    };
    for field in &manifest.config {
        let val = provided
            .get(&field.name)
            .cloned()
            .or_else(|| field.default.clone());
        match val {
            None | Some(Value::Null) => {
                if field.required {
                    return Err(Error::invalid(format!(
                        "pipeline config is missing required field \"{}\"",
                        field.name
                    )));
                }
            }
            Some(v) => {
                let ok = match field.kind.as_str() {
                    "string" => v.is_string(),
                    "number" => v.is_number(),
                    "bool" => v.is_boolean(),
                    "enum" => v
                        .as_str()
                        .is_some_and(|s| field.values.iter().any(|allowed| allowed == s)),
                    "string_list" => v
                        .as_array()
                        .is_some_and(|arr| arr.iter().all(Value::is_string)),
                    _ => false,
                };
                if !ok {
                    return Err(Error::invalid(format!(
                        "pipeline config field \"{}\" has invalid value for kind \"{}\"",
                        field.name, field.kind
                    )));
                }
                out.insert(field.name.clone(), v);
            }
        }
    }
    Ok(Value::Object(out))
}

impl Store {
    // -- Source bundles -----------------------------------------------------

    pub fn preview_source_install(&self, files: &Files) -> Result<SourceInstallPreview> {
        let manifest = parse_and_validate_source_bundle(files)?;
        let digest = bundle_digest(files);
        let review = crate::steward::review_source(&manifest, files);

        let current_version: Option<String> = self
            .conn()
            .query_row(
                "SELECT current_version FROM sources WHERE id = ?1 AND uninstalled = 0",
                params![&manifest.id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();

        if let Some(cur) = &current_version {
            if version_key(&manifest.version) <= version_key(cur) {
                return Err(Error::invalid(format!(
                    "version {} must be newer than installed version {cur}",
                    manifest.version
                )));
            }
        }

        Ok(SourceInstallPreview {
            id: manifest.id.clone(),
            display_name: manifest.display_name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            upgrade: current_version.is_some(),
            current_version,
            digest,
            emits: manifest.emits.clone(),
            capabilities: manifest.capabilities.clone(),
            capability_summary: manifest.capability_summary(),
            config: manifest.config.clone(),
            review,
        })
    }

    pub fn install_source(&self, files: &Files, actor: &str) -> Result<InstalledSource> {
        let preview = self.preview_source_install(files)?;
        let manifest = parse_and_validate_source_bundle(files)?;
        let digest = preview.digest;
        let signature = self.sign_bundle_digest(&digest)?;
        let manifest_json = serde_json::to_string(&manifest)
            .map_err(|e| Error::Internal(format!("can't serialize source manifest: {e}")))?;
        let now = timefmt::now();

        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO sources (id, display_name, current_version, uninstalled, create_time, update_time)
                 VALUES (?1, ?2, ?3, 0, ?4, ?4)
                 ON CONFLICT(id) DO UPDATE SET
                   display_name = excluded.display_name,
                   current_version = excluded.current_version,
                   uninstalled = 0,
                   update_time = excluded.update_time",
                params![&manifest.id, &manifest.display_name, &manifest.version, &now],
            )?;
            tx.execute(
                "INSERT OR REPLACE INTO source_versions (source_id, version, manifest, digest, signature, installer, create_time)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    &manifest.id,
                    &manifest.version,
                    &manifest_json,
                    &digest,
                    &signature,
                    actor,
                    &now
                ],
            )?;
            tx.execute(
                "DELETE FROM source_files WHERE source_id = ?1 AND version = ?2",
                params![&manifest.id, &manifest.version],
            )?;
            for (path, content) in files {
                tx.execute(
                    "INSERT INTO source_files (source_id, version, path, content)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![&manifest.id, &manifest.version, path, content],
                )?;
            }
            tx.commit()?;
        }

        self.source(&manifest.id)
    }

    pub fn list_sources(&self) -> Result<Vec<InstalledSource>> {
        let ids: Vec<String> = {
            let conn = self.conn();
            let mut stmt = conn.prepare(
                "SELECT id FROM sources WHERE uninstalled = 0 AND current_version IS NOT NULL ORDER BY display_name ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.source(&id)?);
        }
        Ok(out)
    }

    pub fn source(&self, id: &str) -> Result<InstalledSource> {
        let conn = self.conn();
        let row: Option<(String, Option<String>, i64, String, String)> = conn
            .query_row(
                "SELECT display_name, current_version, uninstalled, create_time, update_time
                 FROM sources WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let Some((display_name, Some(version), 0, create_time, update_time)) = row else {
            return Err(Error::NotFound(format!("sources/{id} not found")));
        };
        let (manifest_json, digest, signature): (String, String, String) = conn.query_row(
            "SELECT manifest, digest, signature FROM source_versions WHERE source_id = ?1 AND version = ?2",
            params![id, &version],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let manifest: SourceManifest = serde_json::from_str(&manifest_json)
            .map_err(|e| Error::Internal(format!("stored source manifest is invalid: {e}")))?;
        let mut stmt = conn.prepare(
            "SELECT version FROM source_versions WHERE source_id = ?1 ORDER BY create_time ASC",
        )?;
        let versions = stmt
            .query_map(params![id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(InstalledSource {
            path: format!("sources/{id}"),
            id: id.to_string(),
            display_name,
            version,
            manifest,
            digest,
            signature,
            versions,
            create_time,
            update_time,
        })
    }

    pub fn source_file(&self, id: &str, file_path: &str) -> Result<Vec<u8>> {
        let src = self.source(id)?;
        let conn = self.conn();
        conn.query_row(
            "SELECT content FROM source_files WHERE source_id = ?1 AND version = ?2 AND path = ?3",
            params![id, &src.version, file_path],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("sources/{id} file \"{file_path}\" not found")))
    }

    pub fn rollback_source(&self, id: &str, target_version: &str) -> Result<InstalledSource> {
        let now = timefmt::now();
        {
            let conn = self.conn();
            let exists: Option<String> = conn
                .query_row(
                    "SELECT manifest FROM source_versions WHERE source_id = ?1 AND version = ?2",
                    params![id, target_version],
                    |r| r.get(0),
                )
                .optional()?;
            let Some(manifest_json) = exists else {
                return Err(Error::NotFound(format!(
                    "sources/{id} version \"{target_version}\" not found"
                )));
            };
            let manifest: SourceManifest = serde_json::from_str(&manifest_json)
                .map_err(|e| Error::Internal(format!("stored source manifest invalid: {e}")))?;
            conn.execute(
                "UPDATE sources SET display_name = ?1, current_version = ?2, uninstalled = 0, update_time = ?3 WHERE id = ?4",
                params![&manifest.display_name, target_version, &now, id],
            )?;
        }
        self.source(id)
    }

    pub fn uninstall_source(&self, id: &str) -> Result<()> {
        let _ = self.source(id)?;
        let now = timefmt::now();
        let conn = self.conn();
        conn.execute(
            "UPDATE sources SET uninstalled = 1, update_time = ?1 WHERE id = ?2",
            params![&now, id],
        )?;
        conn.execute(
            "UPDATE pipelines SET enabled = 0, update_time = ?1 WHERE source_id = ?2",
            params![&now, id],
        )?;
        Ok(())
    }

    // -- Source Secrets (`<db>.source-secrets`) -----------------------------

    pub fn source_secrets(&self, pipeline_id: &str) -> SourceSecrets {
        let guard = self
            .source_secrets
            .lock()
            .expect("source secret lock poisoned");
        guard
            .pipelines
            .get(pipeline_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn source_auth_status(&self, pipeline_id: &str) -> SourceAuthStatus {
        self.source_secrets(pipeline_id).redacted_status()
    }

    pub fn update_source_secrets(
        &self,
        pipeline_id: &str,
        patch: SourceSecretsPatch,
    ) -> Result<SourceAuthStatus> {
        let _ = self.pipeline(pipeline_id)?;
        let mut guard = self
            .source_secrets
            .lock()
            .expect("source secret lock poisoned");
        let entry = guard
            .pipelines
            .entry(pipeline_id.to_string())
            .or_default();
        let apply = |slot: &mut Option<String>, upd: Option<Option<String>>| {
            if let Some(opt) = upd {
                *slot = opt.and_then(|s| {
                    let t = s.trim().to_string();
                    if t.is_empty() { None } else { Some(t) }
                });
            }
        };
        apply(&mut entry.api_key, patch.api_key);
        apply(&mut entry.basic_username, patch.basic_username);
        apply(&mut entry.basic_password, patch.basic_password);
        apply(&mut entry.oauth_client_id, patch.oauth_client_id);
        apply(&mut entry.oauth_client_secret, patch.oauth_client_secret);
        apply(&mut entry.oauth_access_token, patch.oauth_access_token);
        apply(&mut entry.oauth_refresh_token, patch.oauth_refresh_token);
        if let Some(exp) = patch.oauth_expires_at {
            entry.oauth_expires_at = exp;
        }
        apply(&mut entry.oauth_account_label, patch.oauth_account_label);
        let status = entry.redacted_status();
        if entry.is_empty() {
            guard.pipelines.remove(pipeline_id);
        }
        if let Some(path) = &self.source_secret_path {
            write_source_secrets_file(path, &guard)?;
        }
        Ok(status)
    }

    pub fn clear_source_oauth(&self, pipeline_id: &str) -> Result<SourceAuthStatus> {
        self.update_source_secrets(
            pipeline_id,
            SourceSecretsPatch {
                oauth_access_token: Some(None),
                oauth_refresh_token: Some(None),
                oauth_expires_at: Some(None),
                oauth_account_label: Some(None),
                ..SourceSecretsPatch::default()
            },
        )
    }

    pub fn delete_source_secrets(&self, pipeline_id: &str) -> Result<()> {
        let mut guard = self
            .source_secrets
            .lock()
            .expect("source secret lock poisoned");
        if guard.pipelines.remove(pipeline_id).is_some() {
            if let Some(path) = &self.source_secret_path {
                write_source_secrets_file(path, &guard)?;
            }
        }
        Ok(())
    }

    pub(crate) fn clear_source_secrets_after_restore(&self) {
        if let Some(path) = &self.source_secret_path {
            let _ = std::fs::remove_file(path);
        }
        if let Ok(mut guard) = self.source_secrets.lock() {
            *guard = SourceSecretsStore::default();
        }
    }

    // -- Pipelines ----------------------------------------------------------

    pub fn create_pipeline(&self, req: NewPipeline) -> Result<Pipeline> {
        let display_name = req.display_name.trim().to_string();
        if display_name.is_empty() || display_name.len() > 80 {
            return Err(Error::invalid("display_name must be 1-80 characters"));
        }
        let src = self.source(&req.source_id)?;
        let app = self
            .manifest(&req.target_app_id)?
            .ok_or_else(|| Error::NotFound(format!("apps/{} not found", req.target_app_id)))?;
        let handler = app
            .handlers
            .iter()
            .find(|h| h.id == req.intake_handler_id)
            .ok_or_else(|| {
                Error::invalid(format!(
                    "app \"{}\" has no handler \"{}\"",
                    req.target_app_id, req.intake_handler_id
                ))
            })?;
        let Some(intake) = &handler.intake else {
            return Err(Error::invalid(format!(
                "handler \"{}\" on app \"{}\" is not an intake handler",
                req.intake_handler_id, req.target_app_id
            )));
        };
        let compatible = src
            .manifest
            .emits
            .iter()
            .any(|k| intake.accepts.iter().any(|a| a == k));
        if !compatible {
            return Err(Error::invalid(format!(
                "source \"{}\" emits {:?}, but app \"{}\" intake \"{}\" accepts {:?}",
                src.id, src.manifest.emits, req.target_app_id, req.intake_handler_id, intake.accepts
            )));
        }

        let validated_config = validate_config_values(&src.manifest, &req.config)?;
        let defaults = match req.defaults {
            Value::Null => json!({}),
            Value::Object(_) => req.defaults,
            _ => return Err(Error::invalid("pipeline defaults must be a JSON object")),
        };
        if let Some(sched) = &req.schedule_override {
            let trimmed = sched.trim();
            if !trimmed.is_empty() && parse_interval_seconds(trimmed).is_err() {
                parse_schedule(trimmed)?;
            }
        }
        let folder_path = req
            .folder_path
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty());

        let id = ids::generate("pl");
        let now = timefmt::now();
        let config_json = serde_json::to_string(&validated_config)
            .map_err(|e| Error::Internal(e.to_string()))?;
        let defaults_json =
            serde_json::to_string(&defaults).map_err(|e| Error::Internal(e.to_string()))?;
        let schedule_override = req
            .schedule_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        self.conn().execute(
            "INSERT INTO pipelines (
                id, display_name, source_id, target_app_id, intake_handler_id,
                config_json, defaults_json, folder_path, enabled, schedule_override,
                create_time, update_time
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
            params![
                &id,
                &display_name,
                &req.source_id,
                &req.target_app_id,
                &req.intake_handler_id,
                &config_json,
                &defaults_json,
                &folder_path,
                i64::from(req.enabled),
                &schedule_override,
                &now
            ],
        )?;
        self.pipeline(&id)
    }

    pub fn list_pipelines(&self) -> Result<Vec<Pipeline>> {
        let ids: Vec<String> = {
            let conn = self.conn();
            let mut stmt =
                conn.prepare("SELECT id FROM pipelines ORDER BY create_time ASC")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            out.push(self.pipeline(&id)?);
        }
        Ok(out)
    }

    pub fn pipeline(&self, id: &str) -> Result<Pipeline> {
        let row = {
            let conn = self.conn();
            conn.query_row(
                "SELECT id, display_name, source_id, target_app_id, intake_handler_id,
                        config_json, defaults_json, folder_path, enabled, drop_key_hash,
                        schedule_override, last_run_time, last_run_status, last_run_summary_json,
                        create_time, update_time
                 FROM pipelines WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, i64>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, Option<String>>(10)?,
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, Option<String>>(12)?,
                        r.get::<_, Option<String>>(13)?,
                        r.get::<_, String>(14)?,
                        r.get::<_, String>(15)?,
                    ))
                },
            )
            .optional()?
        };
        let Some((
            id,
            display_name,
            source_id,
            target_app_id,
            intake_handler_id,
            config_json,
            defaults_json,
            folder_path,
            enabled,
            drop_key_hash,
            schedule_override,
            last_run_time,
            last_run_status,
            last_run_summary_json,
            create_time,
            update_time,
        )) = row
        else {
            return Err(Error::NotFound(format!("pipelines/{id} not found")));
        };
        let config = serde_json::from_str(&config_json).unwrap_or_else(|_| json!({}));
        let defaults = serde_json::from_str(&defaults_json).unwrap_or_else(|_| json!({}));
        let last_run_summary = last_run_summary_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());
        let auth_status = self.source_auth_status(&id);
        Ok(Pipeline {
            path: format!("pipelines/{id}"),
            id,
            display_name,
            source_id,
            target_app_id,
            intake_handler_id,
            config,
            defaults,
            folder_path,
            enabled: enabled != 0,
            has_drop_key: drop_key_hash.is_some(),
            schedule_override,
            last_run_time,
            last_run_status,
            last_run_summary,
            auth_status,
            create_time,
            update_time,
        })
    }

    pub fn update_pipeline(&self, id: &str, patch: UpdatePipeline) -> Result<Pipeline> {
        let mut current = self.pipeline(id)?;
        let src = self.source(&current.source_id)?;
        if let Some(name) = patch.display_name {
            let trimmed = name.trim().to_string();
            if trimmed.is_empty() || trimmed.len() > 80 {
                return Err(Error::invalid("display_name must be 1-80 characters"));
            }
            current.display_name = trimmed;
        }
        if let Some(cfg) = patch.config {
            current.config = validate_config_values(&src.manifest, &cfg)?;
        }
        if let Some(defs) = patch.defaults {
            if !defs.is_object() {
                return Err(Error::invalid("pipeline defaults must be a JSON object"));
            }
            current.defaults = defs;
        }
        if let Some(fp) = patch.folder_path {
            current.folder_path = fp.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if let Some(en) = patch.enabled {
            current.enabled = en;
        }
        if let Some(so) = patch.schedule_override {
            let cleaned = so.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if let Some(ref expr) = cleaned {
                if parse_interval_seconds(expr).is_err() {
                    parse_schedule(expr)?;
                }
            }
            current.schedule_override = cleaned;
        }
        let now = timefmt::now();
        let config_json =
            serde_json::to_string(&current.config).map_err(|e| Error::Internal(e.to_string()))?;
        let defaults_json =
            serde_json::to_string(&current.defaults).map_err(|e| Error::Internal(e.to_string()))?;
        self.conn().execute(
            "UPDATE pipelines SET display_name = ?1, config_json = ?2, defaults_json = ?3,
                                  folder_path = ?4, enabled = ?5, schedule_override = ?6,
                                  update_time = ?7
             WHERE id = ?8",
            params![
                &current.display_name,
                &config_json,
                &defaults_json,
                &current.folder_path,
                i64::from(current.enabled),
                &current.schedule_override,
                &now,
                id
            ],
        )?;
        self.pipeline(id)
    }

    pub fn delete_pipeline(&self, id: &str) -> Result<()> {
        let _ = self.pipeline(id)?;
        {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM source_state WHERE pipeline_id = ?1", params![id])?;
            tx.execute("DELETE FROM source_runs WHERE pipeline_id = ?1", params![id])?;
            tx.execute("DELETE FROM ingested_items WHERE pipeline_id = ?1", params![id])?;
            tx.execute("DELETE FROM pipelines WHERE id = ?1", params![id])?;
            tx.commit()?;
        }
        self.delete_source_secrets(id)?;
        Ok(())
    }

    /// Generates and stores a new write-only Drop Key (`hsd_...`), returning plaintext once.
    pub fn rotate_pipeline_drop_key(&self, id: &str) -> Result<String> {
        let _ = self.pipeline(id)?;
        let token = format!("hsd_{}", ids::random(32));
        let hash = sha256_hex(&token);
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE pipelines SET drop_key_hash = ?1, update_time = ?2 WHERE id = ?3",
            params![&hash, &now, id],
        )?;
        Ok(token)
    }

    /// Verifies a write-only Drop Key against `pipeline_id`.
    pub fn verify_pipeline_drop_key(&self, pipeline_id: &str, token: &str) -> Result<bool> {
        if !token.starts_with("hsd_") {
            return Ok(false);
        }
        let stored: Option<Option<String>> = self
            .conn()
            .query_row(
                "SELECT drop_key_hash FROM pipelines WHERE id = ?1",
                params![pipeline_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(Some(expected)) = stored else {
            return Ok(false);
        };
        let actual = sha256_hex(token);
        // Constant-time byte compare
        if expected.len() != actual.len() {
            return Ok(false);
        }
        let mut diff = 0u8;
        for (a, b) in expected.bytes().zip(actual.bytes()) {
            diff |= a ^ b;
        }
        Ok(diff == 0)
    }

    // -- Source state (sync cursor) -----------------------------------------

    pub fn source_state(&self, pipeline_id: &str) -> Result<Value> {
        let raw: Option<String> = self
            .conn()
            .query_row(
                "SELECT values_json FROM source_state WHERE pipeline_id = ?1",
                params![pipeline_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_else(|| json!({})))
    }

    pub fn update_source_state(&self, pipeline_id: &str, patch: &Value) -> Result<Value> {
        if !patch.is_object() {
            return Err(Error::invalid("source state patch must be a JSON object"));
        }
        let mut current = self.source_state(pipeline_id)?;
        crate::merge::apply(&mut current, patch);
        let serialized = serde_json::to_string(&current)
            .map_err(|e| Error::Internal(e.to_string()))?;
        if serialized.len() > MAX_SOURCE_STATE_BYTES {
            return Err(Error::invalid(format!(
                "source state exceeds {MAX_SOURCE_STATE_BYTES} byte limit"
            )));
        }
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO source_state (pipeline_id, values_json, update_time)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(pipeline_id) DO UPDATE SET values_json = excluded.values_json, update_time = excluded.update_time",
            params![pipeline_id, &serialized, &now],
        )?;
        Ok(current)
    }

    // -- Runs & Ledger ------------------------------------------------------

    pub fn start_source_run(&self, pipeline_id: &str, trigger_kind: &str) -> Result<SourceRun> {
        let id = ids::generate("sr");
        let now = timefmt::now();
        self.conn().execute(
            "INSERT INTO source_runs (id, pipeline_id, trigger_kind, state, started_time)
             VALUES (?1, ?2, ?3, 'running', ?4)",
            params![&id, pipeline_id, trigger_kind, &now],
        )?;
        self.source_run(pipeline_id, &id)
    }

    pub fn finish_source_run(
        &self,
        pipeline_id: &str,
        run_id: &str,
        done: FinishSourceRun,
    ) -> Result<SourceRun> {
        let now = timefmt::now();
        let logs_json =
            serde_json::to_string(&done.logs).map_err(|e| Error::Internal(e.to_string()))?;
        let created_json = serde_json::to_string(&done.created_records)
            .map_err(|e| Error::Internal(e.to_string()))?;
        let summary_json = serde_json::to_string(&json!({
            "imported": done.imported_count,
            "updated": done.updated_count,
            "skipped": done.skipped_count,
            "deleted": done.deleted_count,
            "failed": done.failed_count,
        }))
        .map_err(|e| Error::Internal(e.to_string()))?;
        {
            let conn = self.conn();
            conn.execute(
                "UPDATE source_runs
                 SET state = ?1, finished_time = ?2,
                     imported_count = ?3, updated_count = ?4, skipped_count = ?5,
                     deleted_count = ?6, failed_count = ?7,
                     logs_json = ?8, error = ?9, created_records_json = ?10
                 WHERE id = ?11 AND pipeline_id = ?12",
                params![
                    &done.state,
                    &now,
                    done.imported_count,
                    done.updated_count,
                    done.skipped_count,
                    done.deleted_count,
                    done.failed_count,
                    &logs_json,
                    &done.error,
                    &created_json,
                    run_id,
                    pipeline_id
                ],
            )?;
            conn.execute(
                "UPDATE pipelines SET last_run_time = ?1, last_run_status = ?2, last_run_summary_json = ?3, update_time = ?1
                 WHERE id = ?4",
                params![&now, &done.state, &summary_json, pipeline_id],
            )?;
            conn.execute(
                "DELETE FROM source_runs
                 WHERE pipeline_id = ?1 AND id NOT IN (
                   SELECT id FROM source_runs WHERE pipeline_id = ?1 ORDER BY started_time DESC LIMIT ?2
                 )",
                params![pipeline_id, KEEP_RUNS_PER_PIPELINE],
            )?;
        }
        self.source_run(pipeline_id, run_id)
    }

    pub fn mark_source_run_undone(&self, pipeline_id: &str, run_id: &str) -> Result<SourceRun> {
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE source_runs SET state = 'undone' WHERE id = ?1 AND pipeline_id = ?2",
            params![run_id, pipeline_id],
        )?;
        self.conn().execute(
            "DELETE FROM ingested_items WHERE pipeline_id = ?1 AND last_run_id = ?2",
            params![pipeline_id, run_id],
        )?;
        self.conn().execute(
            "UPDATE pipelines SET last_run_status = 'undone', update_time = ?1 WHERE id = ?2",
            params![&now, pipeline_id],
        )?;
        self.source_run(pipeline_id, run_id)
    }

    pub fn source_run(&self, pipeline_id: &str, run_id: &str) -> Result<SourceRun> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id, pipeline_id, trigger_kind, state, started_time, finished_time,
                    imported_count, updated_count, skipped_count, deleted_count, failed_count,
                    logs_json, error, created_records_json
             FROM source_runs WHERE id = ?1 AND pipeline_id = ?2",
            params![run_id, pipeline_id],
            row_to_source_run,
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("pipelines/{pipeline_id}/runs/{run_id} not found")))
    }

    pub fn list_source_runs(&self, pipeline_id: &str, limit: i64) -> Result<Vec<SourceRun>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, pipeline_id, trigger_kind, state, started_time, finished_time,
                    imported_count, updated_count, skipped_count, deleted_count, failed_count,
                    logs_json, error, created_records_json
             FROM source_runs WHERE pipeline_id = ?1 ORDER BY started_time DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pipeline_id, limit.clamp(1, 200)], row_to_source_run)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn ingested_item(
        &self,
        pipeline_id: &str,
        external_id: &str,
    ) -> Result<Option<IngestedItemRecord>> {
        let conn = self.conn();
        conn.query_row(
            "SELECT pipeline_id, external_id, content_hash, kind, status, records_json,
                    last_item_json, last_run_id, error, create_time, update_time
             FROM ingested_items WHERE pipeline_id = ?1 AND external_id = ?2",
            params![pipeline_id, external_id],
            row_to_ingested_item,
        )
        .optional()
        .map_err(Into::into)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_ingested_item(
        &self,
        pipeline_id: &str,
        external_id: &str,
        content_hash: &str,
        kind: &str,
        status: &str,
        records: &[String],
        last_item: Option<&IngestItem>,
        last_run_id: Option<&str>,
        error: Option<&str>,
    ) -> Result<()> {
        let now = timefmt::now();
        let records_json =
            serde_json::to_string(records).map_err(|e| Error::Internal(e.to_string()))?;
        let last_item_json = match last_item {
            Some(it) => Some(serde_json::to_string(it).map_err(|e| Error::Internal(e.to_string()))?),
            None => None,
        };
        self.conn().execute(
            "INSERT INTO ingested_items (
                pipeline_id, external_id, content_hash, kind, status, records_json,
                last_item_json, last_run_id, error, create_time, update_time
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
             ON CONFLICT(pipeline_id, external_id) DO UPDATE SET
                content_hash = excluded.content_hash,
                kind = excluded.kind,
                status = excluded.status,
                records_json = excluded.records_json,
                last_item_json = COALESCE(excluded.last_item_json, ingested_items.last_item_json),
                last_run_id = excluded.last_run_id,
                error = excluded.error,
                update_time = excluded.update_time",
            params![
                pipeline_id,
                external_id,
                content_hash,
                kind,
                status,
                &records_json,
                &last_item_json,
                last_run_id,
                error,
                &now
            ],
        )?;
        Ok(())
    }

    pub fn list_ingested_items(
        &self,
        pipeline_id: &str,
        status: Option<&str>,
        limit: i64,
    ) -> Result<Vec<IngestedItemRecord>> {
        let conn = self.conn();
        let lim = limit.clamp(1, 500);
        if let Some(st) = status {
            let mut stmt = conn.prepare(
                "SELECT pipeline_id, external_id, content_hash, kind, status, records_json,
                        last_item_json, last_run_id, error, create_time, update_time
                 FROM ingested_items WHERE pipeline_id = ?1 AND status = ?2
                 ORDER BY update_time DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![pipeline_id, st, lim], row_to_ingested_item)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        } else {
            let mut stmt = conn.prepare(
                "SELECT pipeline_id, external_id, content_hash, kind, status, records_json,
                        last_item_json, last_run_id, error, create_time, update_time
                 FROM ingested_items WHERE pipeline_id = ?1
                 ORDER BY update_time DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pipeline_id, lim], row_to_ingested_item)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }
}

fn row_to_source_run(r: &rusqlite::Row<'_>) -> rusqlite::Result<SourceRun> {
    let id: String = r.get(0)?;
    let pipeline_id: String = r.get(1)?;
    let logs_json: String = r.get(11)?;
    let created_json: String = r.get(13)?;
    Ok(SourceRun {
        path: format!("pipelines/{pipeline_id}/runs/{id}"),
        id,
        pipeline_id,
        trigger_kind: r.get(2)?,
        state: r.get(3)?,
        started_time: r.get(4)?,
        finished_time: r.get(5)?,
        imported_count: r.get(6)?,
        updated_count: r.get(7)?,
        skipped_count: r.get(8)?,
        deleted_count: r.get(9)?,
        failed_count: r.get(10)?,
        logs: serde_json::from_str(&logs_json).unwrap_or_default(),
        error: r.get(12)?,
        created_records: serde_json::from_str(&created_json).unwrap_or_default(),
    })
}

fn row_to_ingested_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<IngestedItemRecord> {
    let records_json: String = r.get(5)?;
    let last_item_json: Option<String> = r.get(6)?;
    Ok(IngestedItemRecord {
        pipeline_id: r.get(0)?,
        external_id: r.get(1)?,
        content_hash: r.get(2)?,
        kind: r.get(3)?,
        status: r.get(4)?,
        records: serde_json::from_str(&records_json).unwrap_or_default(),
        last_item: last_item_json
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        last_run_id: r.get(7)?,
        error: r.get(8)?,
        create_time: r.get(9)?,
        update_time: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_source_bundle() -> Files {
        let manifest = json!({
            "manifest_version": 1,
            "kind": "source",
            "id": "gmail-test",
            "display_name": "Gmail Test",
            "version": "1.0.0",
            "description": "Test Gmail source",
            "capabilities": {
                "network": { "allow": ["gmail.googleapis.com"] },
                "auth": {
                    "kind": "oauth2",
                    "provider": "google",
                    "authorize_url": "https://accounts.google.com/o/oauth2/v2/auth",
                    "token_url": "https://oauth2.googleapis.com/token",
                    "scopes": ["https://www.googleapis.com/auth/gmail.readonly"],
                    "inject": { "header": "Authorization", "prefix": "Bearer " }
                }
            },
            "config": [
                { "name": "query", "kind": "string", "default": "label:Homestead", "label": "Query" }
            ],
            "emits": ["email"],
            "triggers": [
                { "kind": "schedule", "every": "15m", "handler": "handlers/sync.js" }
            ]
        });
        let mut files = Files::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        files.insert("handlers/sync.js".into(), b"function run() {}".to_vec());
        files
    }

    fn sample_intake_app_bundle() -> Files {
        let manifest = json!({
            "manifest_version": 1,
            "id": "docs-test",
            "display_name": "Docs Test",
            "version": "1.0.0",
            "collections": [{
                "name": "docs",
                "type_name": "doc",
                "id_prefix": "dc",
                "fields": [{"name": "title", "kind": "string", "required": true}]
            }],
            "permissions": ["docs:write", "blobs:read"],
            "handlers": [{
                "id": "intake",
                "file": "handlers/intake.js",
                "intake": { "accepts": ["email", "file"] }
            }]
        });
        let mut files = Files::new();
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&manifest).unwrap(),
        );
        files.insert("handlers/intake.js".into(), b"function run() {}".to_vec());
        files
    }

    #[test]
    fn validates_hosts_and_source_manifest() {
        assert!(validate_allowed_host("gmail.googleapis.com").is_ok());
        assert!(validate_allowed_host("*.googleapis.com").is_err());
        assert!(validate_allowed_host("localhost").is_err());
        assert!(validate_allowed_host("127.0.0.1").is_err());
        assert!(validate_allowed_host("nas.local").is_err());
        assert!(validate_allowed_host("https://gmail.googleapis.com").is_err());
        assert!(validate_allowed_host("gmail.googleapis.com:443").is_err());

        let files = sample_source_bundle();
        let m = parse_and_validate_source_bundle(&files).unwrap();
        assert_eq!(m.id, "gmail-test");
        assert!(m.capability_summary().iter().any(|s| s.contains("One-way only")));
    }

    #[test]
    fn rejects_watch_without_fs_and_webhook_without_capability() {
        let mut files = Files::new();
        files.insert("h.js".into(), b"function run(){}".to_vec());
        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&json!({
                "manifest_version": 1,
                "kind": "source",
                "id": "bad-watch",
                "display_name": "Bad",
                "version": "1.0.0",
                "emits": ["file"],
                "triggers": [{"kind": "watch", "handler": "h.js"}]
            }))
            .unwrap(),
        );
        assert!(parse_and_validate_source_bundle(&files).is_err());

        files.insert(
            "manifest.json".into(),
            serde_json::to_vec(&json!({
                "manifest_version": 1,
                "kind": "source",
                "id": "bad-wh",
                "display_name": "Bad",
                "version": "1.0.0",
                "emits": ["file"],
                "triggers": [{"kind": "webhook", "handler": "h.js"}]
            }))
            .unwrap(),
        );
        assert!(parse_and_validate_source_bundle(&files).is_err());
    }

    #[test]
    fn source_install_pipeline_ledger_and_secret_sidecar() {
        let dir = std::env::temp_dir().join(format!("hs-ingest-test-{}", ids::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("homestead.db");
        let store = Store::open(&db_path).unwrap();

        let src = store
            .install_source(&sample_source_bundle(), "people/admin")
            .unwrap();
        assert_eq!(src.version, "1.0.0");
        assert!(store.verify_bundle_signature(&src.digest, &src.signature).unwrap());

        store
            .install_app(&sample_intake_app_bundle(), "people/admin")
            .unwrap();

        let pl = store
            .create_pipeline(NewPipeline {
                display_name: "Family Gmail".into(),
                source_id: "gmail-test".into(),
                target_app_id: "docs-test".into(),
                intake_handler_id: "intake".into(),
                config: json!({}),
                defaults: json!({"tags": ["email"]}),
                folder_path: None,
                enabled: true,
                schedule_override: None,
            })
            .unwrap();
        assert_eq!(pl.config["query"], "label:Homestead");
        assert!(!pl.auth_status.configured);

        // Secrets live in 0o600 sidecar, never returned in plaintext
        let status = store
            .update_source_secrets(
                &pl.id,
                SourceSecretsPatch {
                    oauth_client_id: Some(Some("cid-123".into())),
                    oauth_client_secret: Some(Some("csec-456".into())),
                    oauth_refresh_token: Some(Some("rt-789".into())),
                    oauth_account_label: Some(Some("alex@example.com".into())),
                    ..SourceSecretsPatch::default()
                },
            )
            .unwrap();
        assert!(status.configured);
        assert!(status.connected);
        assert!(status.has_oauth_client);
        let secret_file = dir.join("homestead.db.source-secrets");
        assert!(secret_file.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&secret_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Drop key verification
        let drop_key = store.rotate_pipeline_drop_key(&pl.id).unwrap();
        assert!(drop_key.starts_with("hsd_"));
        assert!(store.verify_pipeline_drop_key(&pl.id, &drop_key).unwrap());
        assert!(!store.verify_pipeline_drop_key(&pl.id, "hsd_wrong").unwrap());

        // Ledger & run tracking
        let run = store.start_source_run(&pl.id, "manual").unwrap();
        let item = IngestItem {
            external_id: "gmail:m1".into(),
            content_hash: None,
            kind: "email".into(),
            occurred_time: Some("2026-11-25T10:00:00Z".into()),
            title: Some("Receipt".into()),
            text: Some("Paid $42".into()),
            blobs: vec![],
            data: json!({"from": "shop@example.com"}),
            group_key: Some("gmail:t1".into()),
            source_url: None,
            hints: IngestHints::default(),
        };
        item.validate().unwrap();
        let hash = item.compute_content_hash();
        store
            .upsert_ingested_item(
                &pl.id,
                &item.external_id,
                &hash,
                &item.kind,
                "delivered",
                &["docs/dc1".into()],
                Some(&item),
                Some(&run.id),
                None,
            )
            .unwrap();
        let stored_item = store.ingested_item(&pl.id, "gmail:m1").unwrap().unwrap();
        assert_eq!(stored_item.records, vec!["docs/dc1".to_string()]);

        let finished = store
            .finish_source_run(
                &pl.id,
                &run.id,
                FinishSourceRun {
                    state: "succeeded".into(),
                    imported_count: 1,
                    created_records: vec!["docs/dc1".into()],
                    ..FinishSourceRun::default()
                },
            )
            .unwrap();
        assert_eq!(finished.state, "succeeded");
        assert_eq!(finished.imported_count, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

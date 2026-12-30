//! Declarative `homestead.yaml` manifest parsing, 3-way conflict planning,
//! idempotent Blueprint reconciliation, and export.
//!
//! A Blueprint manifest (`api_version: homestead/v1`) declares collections (with Permissions v2
//! CEL policies), groups, workers, scoped apps/agents (with AI policies), lifecycle hooks,
//! custom actions, optional seed records, and an optional static frontend site.
//!
//! Safety guarantees:
//! - **3-way drift detection:** tracks `last_applied_hash` per managed resource in `blueprints`.
//! - **Ownership isolation:** refuses to modify resources owned by another blueprint or unmanaged
//!   resources unless `--adopt` is passed (which only claims unmanaged resources).
//! - **Breaking schema protection:** refuses field removals, kind changes, enum narrowing,
//!   or newly required fields on non-empty collections unless `--allow-breaking` is set.
//! - **Non-destructive removal:** collections removed from `homestead.yaml` are retained and
//!   marked `orphaned: true` by default; `--prune` deletes only empty, unreferenced
//!   collections; `--prune --force-delete-data` explicitly deletes non-empty ones.
//! - **Security downgrade warnings:** flags scope widening, disabling `local_only`, or
//!   removing `require_proposal` / `deny` / `!actor.is_agent` protections.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::hooks::{
    validate_cron_expr, ActionScope, AiHandlerConfig, CreateActionInput, CreateHookInput,
    CreateScheduleInput, CreateWorkerInput, ExecutionMode, FailurePolicy, HookEvent,
    ScheduleTargetKind, TokenMode, TransportKind, UpdateActionInput, UpdateHookInput,
    UpdateScheduleInput, UpdateWorkerInput,
};
use crate::policy::{ClientKind, CollectionPolicy};
use crate::schema::{self, Collection, Field, Kind};
use crate::{ids, timefmt, CreateGroupInput, Error, Result, Store};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS blueprints (
    id                     TEXT PRIMARY KEY,
    display_name           TEXT NOT NULL DEFAULT '',
    version                TEXT NOT NULL DEFAULT '',
    description            TEXT NOT NULL DEFAULT '',
    source                 TEXT NOT NULL DEFAULT '',
    manifest_sha256        TEXT NOT NULL,
    managed_resources_json TEXT NOT NULL DEFAULT '{}',
    site_dir               TEXT,
    site_mount             TEXT NOT NULL DEFAULT '',
    site_spa_fallback      INTEGER NOT NULL DEFAULT 1,
    install_time           TEXT NOT NULL,
    update_time            TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS mcp_prompts (
    name           TEXT PRIMARY KEY,
    description    TEXT NOT NULL DEFAULT '',
    arguments_json TEXT NOT NULL DEFAULT '[]',
    template       TEXT NOT NULL,
    create_time    TEXT NOT NULL,
    update_time    TEXT NOT NULL
);
"#;

pub const MANIFEST_API_VERSION: &str = "homestead/v1";

fn default_api_version() -> String {
    MANIFEST_API_VERSION.to_string()
}

fn default_true() -> bool {
    true
}

fn default_priority() -> i64 {
    100
}

fn default_hook_max_attempts() -> i64 {
    5
}

fn default_action_max_attempts() -> i64 {
    3
}

fn default_allow_cel() -> String {
    "actor.is_authenticated == true".to_string()
}

fn default_agent_kind() -> ClientKind {
    ClientKind::Agent
}

/// Top-level `homestead.yaml` / `homestead.json` manifest.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestV1 {
    #[serde(default = "default_api_version")]
    pub api_version: String,
    pub blueprint: BlueprintMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<AuthManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub collections: BTreeMap<String, CollectionManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub groups: BTreeMap<String, GroupManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub workers: BTreeMap<String, WorkerManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agents: BTreeMap<String, AgentManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hooks: BTreeMap<String, HookManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, ActionManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub schedules: BTreeMap<String, ScheduleManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp_prompts: BTreeMap<String, McpPromptManifest>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub seed: BTreeMap<String, Vec<Value>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlueprintMeta {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub license: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteMount {
    /// Mounted on its own isolated app origin (`{blueprint}.apps.localhost` / `/apps/{blueprint}/`).
    #[default]
    App,
    /// Mounted at `/` on the Hub origin (Admin Console moves to `/_/`).
    Root,
}

impl SiteMount {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Root => "root",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "app" => Ok(Self::App),
            "root" | "/" => Ok(Self::Root),
            other => Err(Error::invalid(format!(
                "invalid site.mount \"{other}\": expected \"app\" or \"root\""
            ))),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteSpec {
    pub dir: String,
    #[serde(default = "default_true")]
    pub spa_fallback: bool,
    #[serde(default)]
    pub mount: SiteMount,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub type_name: String,
    #[serde(default, alias = "id_prefix", skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<Field>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<CollectionPolicy>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuthManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signup_mode: Option<crate::SignupMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_min_length: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_email_verification: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_passkeys: Option<bool>,
}

/// A declarative group membership entry in `homestead.yaml` (`groups.<id>.members`).
///
/// Accepts either a shorthand subject path (`"groups/role-member"`) or an explicit object
/// (`{ member: "groups/role-admin", role: "manager" }`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum GroupMemberManifest {
    Path(String),
    Detailed(GroupMemberSpec),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GroupMemberSpec {
    pub member: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expire_time: Option<String>,
}

impl GroupMemberManifest {
    pub fn normalized(&self) -> Result<(String, String, Option<String>)> {
        let (raw_member, raw_role, expire_time) = match self {
            Self::Path(p) => (p.as_str(), None, None),
            Self::Detailed(spec) => (
                spec.member.as_str(),
                spec.role.as_deref(),
                spec.expire_time.clone(),
            ),
        };
        let member = crate::groups::validate_group_member_path(raw_member)?;
        let role = match raw_role.map(str::trim).unwrap_or("member") {
            "" | "member" => "member".to_string(),
            "manager" => "manager".to_string(),
            other => {
                return Err(Error::invalid(format!(
                    "group member role must be \"member\" or \"manager\" (got \"{other}\")"
                )))
            }
        };
        Ok((member, role, expire_time))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupManifest {
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<GroupMemberManifest>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerManifest {
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentAiPolicyManifest {
    #[serde(default)]
    pub local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_call_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_token_limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentManifest {
    #[serde(default)]
    pub display_name: String,
    #[serde(default = "default_agent_kind")]
    pub kind: ClientKind,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cel_constraint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_policy: Option<AgentAiPolicyManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_limits: Option<crate::guardrails::SetAgentWriteLimitsInput>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct McpPromptArg {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct McpPromptManifest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<McpPromptArg>,
    pub template: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpPrompt {
    pub path: String,
    pub name: String,
    pub description: String,
    pub arguments: Vec<McpPromptArg>,
    pub template: String,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookManifest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub collection: String,
    pub event: HookEvent,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_cel: Option<String>,
    #[serde(default, alias = "worker_id", skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai_config", skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiHandlerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub failure_policy: FailurePolicy,
    #[serde(default = "default_hook_max_attempts")]
    pub max_attempts: i64,
    #[serde(default)]
    pub recheck_on_approval: bool,
    #[serde(default)]
    pub token_mode: TokenMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_scopes: Vec<String>,
    #[serde(default)]
    pub allow_self_trigger: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mutates_fields: Vec<String>,
    #[serde(default)]
    pub can_require_proposal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionManifest {
    pub name: String,
    pub scope: ActionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, alias = "mode")]
    pub execution_mode: ExecutionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default, alias = "worker_id", skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai_config", skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiHandlerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    #[serde(default = "default_action_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_allow_cel")]
    pub allow_cel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_proposal_cel: Option<String>,
    #[serde(default = "default_true")]
    pub expose_mcp: bool,
    #[serde(default)]
    pub token_mode: TokenMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_scopes: Vec<String>,
}

/// Declarative cron schedule entry in `homestead.yaml` (`schedules:`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduleManifest {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(alias = "cron")]
    pub cron_expr: String,
    #[serde(default = "default_utc_tz")]
    pub timezone: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, alias = "action_id", skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, alias = "worker_id", skip_serializing_if = "Option::is_none")]
    pub worker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_secret: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai_config", skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiHandlerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
    #[serde(default = "default_action_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_schedule_token_mode")]
    pub token_mode: TokenMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_scopes: Vec<String>,
}

fn default_utc_tz() -> String {
    "UTC".to_string()
}

fn default_schedule_token_mode() -> TokenMode {
    TokenMode::Scoped
}

/// Stored metadata for one managed resource owned by an installed blueprint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManagedResourceEntry {
    pub last_applied_hash: String,
    #[serde(default)]
    pub orphaned: bool,
}

/// Persisted blueprint installation record (`blueprints/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueprintRecord {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub description: String,
    pub source: String,
    pub manifest_sha256: String,
    pub managed_resources: BTreeMap<String, ManagedResourceEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_dir: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub site_mount: String,
    pub site_spa_fallback: bool,
    pub install_time: String,
    pub update_time: String,
}

/// Controls conflict resolution and pruning during `plan_blueprint` / `apply_blueprint`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanOptions {
    /// Adopt pre-existing unmanaged resources into this blueprint (never steals from another blueprint).
    #[serde(default)]
    pub adopt: bool,
    /// Overwrite resources that were manually edited in the Console since last apply.
    #[serde(default)]
    pub force_conflicts: bool,
    /// Allow breaking schema edits (field removal, kind change, enum narrowing, newly required)
    /// on collections that contain live records.
    #[serde(default)]
    pub allow_breaking: bool,
    /// Allow security downgrades (widening agent scopes, disabling `local_only`, removing
    /// `require_proposal` / `deny` / `!actor.is_agent` protections).
    #[serde(default)]
    pub allow_security_changes: bool,
    /// Delete resources removed from the manifest (only resources owned by this blueprint).
    #[serde(default)]
    pub prune: bool,
    /// Combined with `prune`: allow deleting non-empty collections and their records.
    #[serde(default)]
    pub force_delete_data: bool,
    /// Overwrite existing seed records (intended for `homestead dev`).
    #[serde(default)]
    pub reset_seed: bool,
    /// Override `site.mount` from the manifest (`"app"` or `"root"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount_override: Option<SiteMount>,
    /// Source descriptor stored on the blueprint record (local path or `github:owner/repo@sha`).
    #[serde(default)]
    pub source: String,
    /// Resolved filesystem path for `site.dir` on this host (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_site_dir: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    Create,
    Update,
    Unchanged,
    Skip,
    Retained,
    Prune,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanItem {
    pub resource: String,
    pub action: PlanAction,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    OwnershipCollision,
    ManualDrift,
    BreakingSchemaChange,
    SecurityDowngrade,
    PruneBlocked,
    SiteMountCollision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanConflict {
    pub kind: ConflictKind,
    pub resource: String,
    pub message: String,
    pub resolution: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityWarning {
    pub resource: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlueprintPlan {
    pub blueprint_id: String,
    pub blueprint_name: String,
    pub version: String,
    pub manifest_sha256: String,
    pub items: Vec<PlanItem>,
    pub conflicts: Vec<PlanConflict>,
    pub security_warnings: Vec<SecurityWarning>,
    pub external_webhooks: Vec<String>,
    pub effective_site_mount: Option<SiteMount>,
}

impl BlueprintPlan {
    pub fn has_blocking_conflicts(&self) -> bool {
        !self.conflicts.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MintedCredential {
    pub kind: String,
    pub id: String,
    pub path: String,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApplyBlueprintResult {
    pub blueprint: BlueprintRecord,
    pub plan: BlueprintPlan,
    pub minted_credentials: Vec<MintedCredential>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteBlueprintResult {
    pub blueprint_id: String,
    pub pruned: Vec<String>,
    pub retained: Vec<String>,
}

/// Expands `${VAR}` and `${VAR:-default}` references inside raw manifest text.
pub fn expand_env_vars(raw: &str, lookup: impl Fn(&str) -> Option<String>) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            let start = i + 2;
            let Some(rel_end) = raw[start..].find('}') else {
                return Err(Error::invalid("unclosed `${...}` interpolation in manifest"));
            };
            let expr = &raw[start..start + rel_end];
            let (var_name, default_val) = match expr.split_once(":-") {
                Some((k, d)) => (k.trim(), Some(d)),
                None => (expr.trim(), None),
            };
            if var_name.is_empty()
                || !var_name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(Error::invalid(format!(
                    "invalid environment variable name \"{var_name}\" in manifest"
                )));
            }
            match lookup(var_name).filter(|v| !v.is_empty()) {
                Some(val) => out.push_str(&val),
                None => match default_val {
                    Some(def) => out.push_str(def),
                    None => {
                        return Err(Error::invalid(format!(
                            "missing required environment variable \"{var_name}\" referenced in manifest"
                        )));
                    }
                },
            }
            i = start + rel_end + 1;
        } else {
            let ch = raw[i..].chars().next().expect("utf8 char");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Ok(out)
}

/// Parses a `homestead.yaml` or `homestead.json` manifest string.
pub fn parse_manifest(raw: &str) -> Result<ManifestV1> {
    let manifest: ManifestV1 = serde_yaml_ng::from_str(raw)
        .map_err(|e| Error::invalid(format!("invalid homestead manifest: {e}")))?;
    validate_manifest_structure(&manifest)?;
    Ok(manifest)
}

/// Serializes a [`ManifestV1`] to canonical YAML.
pub fn serialize_manifest_yaml(manifest: &ManifestV1) -> Result<String> {
    serde_yaml_ng::to_string(manifest)
        .map_err(|e| Error::Internal(format!("could not serialize manifest YAML: {e}")))
}

fn validate_manifest_structure(m: &ManifestV1) -> Result<()> {
    if m.api_version.trim() != MANIFEST_API_VERSION {
        return Err(Error::invalid(format!(
            "unsupported manifest api_version \"{}\": expected \"{MANIFEST_API_VERSION}\"",
            m.api_version
        )));
    }
    ids::validate(&m.blueprint.id).map_err(|e| Error::invalid(format!("invalid blueprint.id: {e}")))?;
    for (id, hook) in &m.hooks {
        ids::validate(id).map_err(|e| Error::invalid(format!("invalid hook id \"{id}\": {e}")))?;
        let count = usize::from(hook.worker.is_some())
            + usize::from(hook.http_url.is_some())
            + usize::from(hook.ai.is_some());
        if count != 1 {
            return Err(Error::invalid(format!(
                "hooks/{id} must specify exactly one of `worker`, `http_url`, or `ai`"
            )));
        }
        if hook.event.is_auth_event() {
            if hook.collection.trim() != "auth" {
                return Err(Error::invalid(format!(
                    "hooks/{id}: {} hooks must target collection \"auth\"",
                    hook.event.as_str()
                )));
            }
            if hook.ai.is_some() {
                return Err(Error::invalid(format!(
                    "hooks/{id}: {} hooks cannot use `ai` transport because payloads contain sensitive one-time tokens",
                    hook.event.as_str()
                )));
            }
        } else if hook.collection.trim() == "auth" {
            return Err(Error::invalid(format!(
                "hooks/{id}: collection \"auth\" only supports auth_* lifecycle hook events"
            )));
        }
    }
    for (id, action) in &m.actions {
        ids::validate(id)
            .map_err(|e| Error::invalid(format!("invalid action id \"{id}\": {e}")))?;
        let count = usize::from(action.worker.is_some())
            + usize::from(action.http_url.is_some())
            + usize::from(action.ai.is_some());
        if count != 1 {
            return Err(Error::invalid(format!(
                "actions/{id} must specify exactly one of `worker`, `http_url`, or `ai`"
            )));
        }
    }
    for (id, sched) in &m.schedules {
        ids::validate(id)
            .map_err(|e| Error::invalid(format!("invalid schedule id \"{id}\": {e}")))?;
        validate_cron_expr(&sched.cron_expr)
            .map_err(|e| Error::invalid(format!("schedules/{id}: {e}")))?;
        let count = usize::from(sched.action.is_some())
            + usize::from(sched.worker.is_some())
            + usize::from(sched.http_url.is_some())
            + usize::from(sched.ai.is_some());
        if count != 1 {
            return Err(Error::invalid(format!(
                "schedules/{id} must specify exactly one of `action`, `worker`, `http_url`, or `ai`"
            )));
        }
    }
    if let Some(auth) = &m.auth {
        if let Some(min_len) = auth.password_min_length {
            if !(6..=128).contains(&min_len) {
                return Err(Error::invalid(format!(
                    "auth.password_min_length must be between 6 and 128 (got {min_len})"
                )));
            }
        }
    }
    for (id, spec) in &m.groups {
        ids::validate(id).map_err(|e| Error::invalid(format!("invalid group id \"{id}\": {e}")))?;
        for entry in &spec.members {
            let (member, _, _) = entry
                .normalized()
                .map_err(|e| Error::invalid(format!("groups/{id}.members: {e}")))?;
            if member == format!("groups/{id}") {
                return Err(Error::invalid(format!(
                    "groups/{id} cannot include itself as a member"
                )));
            }
        }
    }
    for id in m.workers.keys() {
        ids::validate(id)
            .map_err(|e| Error::invalid(format!("invalid worker id \"{id}\": {e}")))?;
    }
    for id in m.agents.keys() {
        ids::validate(id).map_err(|e| Error::invalid(format!("invalid agent id \"{id}\": {e}")))?;
    }
    for (coll, rows) in &m.seed {
        for (idx, row) in rows.iter().enumerate() {
            let Some(obj) = row.as_object() else {
                return Err(Error::invalid(format!(
                    "seed.{coll}[{idx}] must be a JSON/YAML object"
                )));
            };
            let Some(rec_id) = obj.get("id").and_then(|v| v.as_str()) else {
                return Err(Error::invalid(format!(
                    "seed.{coll}[{idx}] must specify an explicit `id` for idempotency"
                )));
            };
            ids::validate(rec_id).map_err(|e| {
                Error::invalid(format!("seed.{coll}[{idx}] has invalid id \"{rec_id}\": {e}"))
            })?;
        }
    }
    Ok(())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn canonical_hash<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    sha256_hex(&bytes)
}

fn collection_from_manifest(name: &str, spec: &CollectionManifest) -> Collection {
    Collection {
        name: name.to_string(),
        parent: spec.parent.clone(),
        type_name: spec.type_name.clone(),
        id_prefix: spec.prefix.clone(),
        description: spec.description.clone(),
        fields: spec.fields.clone(),
        policy: spec.policy.clone(),
    }
}

/// Orders collections so every `parent` and every `reference.collection` target declared in the
/// same manifest is registered before any collection that depends on it.
///
/// Ties are broken deterministically by `(path_depth, name)`. If two collections mutually
/// reference each other, remaining entries fall back to `(path_depth, name)` order.
fn order_collections_topologically<'a>(
    collections: &'a BTreeMap<String, CollectionManifest>,
) -> Vec<(&'a String, &'a CollectionManifest)> {
    let mut in_degree: HashMap<&'a String, usize> = HashMap::new();
    let mut dependents: HashMap<&'a String, Vec<&'a String>> = HashMap::new();

    for name in collections.keys() {
        in_degree.insert(name, 0);
        dependents.insert(name, Vec::new());
    }

    for (name, spec) in collections {
        let mut deps: HashSet<&str> = HashSet::new();
        if let Some(p) = spec.parent.as_deref() {
            if p != name.as_str() && collections.contains_key(p) {
                deps.insert(p);
            }
        }
        if let Some((prefix_parent, _)) = name.rsplit_once('/') {
            if prefix_parent != name.as_str() && collections.contains_key(prefix_parent) {
                deps.insert(prefix_parent);
            }
        }
        let raw_coll = collection_from_manifest(name, spec);
        for target in schema::reference_targets(&raw_coll) {
            if target != name.as_str() && collections.contains_key(target) {
                deps.insert(target);
            }
        }

        for dep in deps {
            if let Some((dep_key, _)) = collections.get_key_value(dep) {
                dependents.get_mut(dep_key).unwrap().push(name);
                *in_degree.get_mut(name).unwrap() += 1;
            }
        }
    }

    let mut ready: BTreeSet<(usize, &'a String)> = in_degree
        .iter()
        .filter(|(_, deg)| **deg == 0)
        .map(|(name, _)| (name.matches('/').count(), *name))
        .collect();

    let mut ordered = Vec::with_capacity(collections.len());
    let mut visited: HashSet<&'a String> = HashSet::with_capacity(collections.len());

    while let Some((_, name)) = ready.pop_first() {
        if !visited.insert(name) {
            continue;
        }
        ordered.push((name, &collections[name]));
        if let Some(children) = dependents.get(name) {
            for child in children {
                let deg = in_degree.get_mut(child).unwrap();
                *deg = deg.saturating_sub(1);
                if *deg == 0 {
                    ready.insert((child.matches('/').count(), *child));
                }
            }
        }
    }

    // Fallback for mutual reference cycles: append remaining deterministically.
    if ordered.len() < collections.len() {
        let mut remaining: Vec<(&'a String, &'a CollectionManifest)> = collections
            .iter()
            .filter(|(k, _)| !visited.contains(*k))
            .collect();
        remaining.sort_by(|(a, _), (b, _)| {
            a.matches('/')
                .count()
                .cmp(&b.matches('/').count())
                .then_with(|| a.cmp(b))
        });
        ordered.extend(remaining);
    }

    ordered
}

fn collection_hash(coll: &Collection) -> String {
    canonical_hash(&json!({
        "name": coll.name,
        "parent": coll.parent,
        "type_name": coll.type_name,
        "id_prefix": coll.id_prefix,
        "description": coll.description,
        "fields": coll.fields,
        "policy": coll.policy,
    }))
}

fn group_hash(display_name: &str, description: &str) -> String {
    canonical_hash(&json!({
        "display_name": display_name.trim(),
        "description": description.trim(),
    }))
}

fn worker_hash(display_name: &str, description: &str) -> String {
    canonical_hash(&json!({
        "display_name": display_name.trim(),
        "description": description.trim(),
    }))
}

fn normalize_group_ids(groups: &[String]) -> Vec<String> {
    let mut out: Vec<String> = groups
        .iter()
        .map(|g| g.trim().strip_prefix("groups/").unwrap_or(g.trim()).to_string())
        .filter(|g| !g.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn agent_hash(
    display_name: &str,
    kind: ClientKind,
    scopes: &[String],
    groups: &[String],
    cel_constraint: Option<&str>,
    ai_policy: Option<&AgentAiPolicyManifest>,
    write_limits: Option<&crate::guardrails::SetAgentWriteLimitsInput>,
) -> String {
    let mut sorted_scopes = scopes.to_vec();
    sorted_scopes.sort();
    sorted_scopes.dedup();
    let mut obj = serde_json::Map::new();
    obj.insert("display_name".into(), json!(display_name.trim()));
    obj.insert("kind".into(), json!(kind.as_str()));
    obj.insert("scopes".into(), json!(sorted_scopes));
    obj.insert("ai_policy".into(), json!(ai_policy));
    let norm_groups = normalize_group_ids(groups);
    if !norm_groups.is_empty() {
        obj.insert("groups".into(), json!(norm_groups));
    }
    if let Some(cel) = cel_constraint.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("cel_constraint".into(), json!(cel));
    }
    if let Some(wl) = write_limits {
        obj.insert("write_limits".into(), json!(wl));
    }
    canonical_hash(&Value::Object(obj))
}

fn is_valid_prompt_name(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 63
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
}

fn mcp_prompt_hash(spec: &McpPromptManifest) -> String {
    canonical_hash(&json!({
        "description": spec.description.trim(),
        "arguments": spec.arguments,
        "template": spec.template,
    }))
}

/// Renders a stored [`McpPrompt`] with `{{arg_name}}` interpolation into a standard MCP `prompts/get` result.
pub fn render_mcp_prompt(prompt: &McpPrompt, args: &Value) -> Result<Value> {
    let map = args.as_object();
    let mut rendered = prompt.template.clone();
    for arg in &prompt.arguments {
        let val = map
            .and_then(|m| m.get(&arg.name))
            .and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Null => None,
                other => Some(other.to_string()),
            });
        match val {
            Some(v) => {
                rendered = rendered.replace(&format!("{{{{{}}}}}", arg.name), &v);
            }
            None if arg.required => {
                return Err(Error::invalid(format!(
                    "prompt \"{}\" requires argument \"{}\"",
                    prompt.name, arg.name
                )));
            }
            None => {
                rendered = rendered.replace(&format!("{{{{{}}}}}", arg.name), "");
            }
        }
    }
    Ok(json!({
        "description": prompt.description,
        "messages": [
            {
                "role": "user",
                "content": {
                    "type": "text",
                    "text": rendered
                }
            }
        ]
    }))
}

fn hook_hash(h: &HookManifest) -> String {
    let transport = if h.worker.is_some() {
        "pull"
    } else if h.ai.is_some() {
        "ai"
    } else {
        "http"
    };
    canonical_hash(&json!({
        "display_name": h.display_name.trim(),
        "description": h.description.trim(),
        "collection": h.collection,
        "event": h.event.as_str(),
        "priority": h.priority,
        "enabled": h.enabled,
        "filter_cel": h.filter_cel,
        "transport": transport,
        "worker": h.worker,
        "http_url": h.http_url,
        "http_headers": h.http_headers,
        "ai": h.ai,
        "timeout_ms": h.timeout_ms,
        "failure_policy": h.failure_policy.as_str(),
        "max_attempts": h.max_attempts,
        "recheck_on_approval": h.recheck_on_approval,
        "token_mode": h.token_mode.as_str(),
        "token_scopes": h.token_scopes,
        "allow_self_trigger": h.allow_self_trigger,
        "mutates_fields": h.mutates_fields,
        "can_require_proposal": h.can_require_proposal,
    }))
}

fn live_hook_hash(h: &crate::Hook) -> String {
    let mut scopes = h.token_scopes.clone();
    scopes.sort();
    canonical_hash(&json!({
        "display_name": h.display_name.trim(),
        "description": h.description.trim(),
        "collection": h.collection,
        "event": h.event.as_str(),
        "priority": h.priority,
        "enabled": h.enabled,
        "filter_cel": h.filter_cel,
        "transport": h.transport.as_str(),
        "worker": h.worker_id,
        "http_url": h.http_url,
        "http_headers": h.http_headers,
        "ai": h.ai_config,
        "timeout_ms": Some(h.timeout_ms),
        "failure_policy": h.failure_policy.as_str(),
        "max_attempts": h.max_attempts,
        "recheck_on_approval": h.recheck_on_approval,
        "token_mode": h.token_mode.as_str(),
        "token_scopes": h.token_scopes,
        "allow_self_trigger": h.allow_self_trigger,
        "mutates_fields": h.mutates_fields,
        "can_require_proposal": h.can_require_proposal,
    }))
}

fn action_hash(a: &ActionManifest) -> String {
    let transport = if a.worker.is_some() {
        "pull"
    } else if a.ai.is_some() {
        "ai"
    } else {
        "http"
    };
    canonical_hash(&json!({
        "name": a.name,
        "scope": a.scope.as_str(),
        "collection": a.collection,
        "display_name": a.display_name.trim(),
        "description": a.description.trim(),
        "enabled": a.enabled,
        "execution_mode": a.execution_mode.as_str(),
        "input_schema": a.input_schema,
        "output_schema": a.output_schema,
        "transport": transport,
        "worker": a.worker,
        "http_url": a.http_url,
        "http_headers": a.http_headers,
        "ai": a.ai,
        "timeout_ms": a.timeout_ms,
        "max_attempts": a.max_attempts,
        "allow_cel": a.allow_cel,
        "require_proposal_cel": a.require_proposal_cel,
        "expose_mcp": a.expose_mcp,
        "token_mode": a.token_mode.as_str(),
        "token_scopes": a.token_scopes,
    }))
}

fn live_action_hash(a: &crate::Action) -> String {
    canonical_hash(&json!({
        "name": a.name,
        "scope": a.scope.as_str(),
        "collection": a.collection,
        "display_name": a.display_name.trim(),
        "description": a.description.trim(),
        "enabled": a.enabled,
        "execution_mode": a.execution_mode.as_str(),
        "input_schema": Some(&a.input_schema),
        "output_schema": Some(&a.output_schema),
        "transport": a.transport.as_str(),
        "worker": a.worker_id,
        "http_url": a.http_url,
        "http_headers": a.http_headers,
        "ai": a.ai_config,
        "timeout_ms": Some(a.timeout_ms),
        "max_attempts": a.max_attempts,
        "allow_cel": a.allow_cel,
        "require_proposal_cel": a.require_proposal_cel,
        "expose_mcp": a.expose_mcp,
        "token_mode": a.token_mode.as_str(),
        "token_scopes": a.token_scopes,
    }))
}

fn schedule_target_kind(s: &ScheduleManifest) -> ScheduleTargetKind {
    if s.action.is_some() {
        ScheduleTargetKind::Action
    } else if s.worker.is_some() {
        ScheduleTargetKind::Worker
    } else if s.ai.is_some() {
        ScheduleTargetKind::Ai
    } else {
        ScheduleTargetKind::Http
    }
}

fn schedule_hash(s: &ScheduleManifest) -> String {
    canonical_hash(&json!({
        "display_name": s.display_name.trim(),
        "description": s.description.trim(),
        "cron_expr": s.cron_expr.trim(),
        "timezone": s.timezone.trim(),
        "enabled": s.enabled,
        "target_kind": schedule_target_kind(s).as_str(),
        "action": s.action.as_deref().map(|a| a.strip_prefix("actions/").unwrap_or(a)),
        "worker": s.worker.as_deref().map(|w| w.strip_prefix("workers/").unwrap_or(w)),
        "http_url": s.http_url,
        "http_headers": s.http_headers,
        "ai": s.ai,
        "input": s.input.clone().unwrap_or_else(|| json!({})),
        "timeout_ms": s.timeout_ms.unwrap_or(crate::hooks::DEFAULT_AFTER_TIMEOUT_MS),
        "max_attempts": s.max_attempts,
        "token_mode": s.token_mode.as_str(),
        "token_scopes": s.token_scopes,
    }))
}

fn live_schedule_hash(s: &crate::Schedule) -> String {
    canonical_hash(&json!({
        "display_name": s.display_name.trim(),
        "description": s.description.trim(),
        "cron_expr": s.cron_expr.trim(),
        "timezone": s.timezone.trim(),
        "enabled": s.enabled,
        "target_kind": s.target_kind.as_str(),
        "action": s.action_id,
        "worker": s.worker_id,
        "http_url": s.http_url,
        "http_headers": s.http_headers,
        "ai": s.ai_config,
        "input": s.input,
        "timeout_ms": s.timeout_ms,
        "max_attempts": s.max_attempts,
        "token_mode": s.token_mode.as_str(),
        "token_scopes": s.token_scopes,
    }))
}

/// Checks for breaking schema transitions between `existing` and `desired`.
fn detect_breaking_schema_changes(existing: &Collection, desired: &Collection) -> Vec<String> {
    let mut reasons = Vec::new();
    let old_by_name: HashMap<&str, &Field> = existing
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let new_by_name: HashMap<&str, &Field> = desired
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();

    for (name, old_f) in &old_by_name {
        match new_by_name.get(name) {
            None => reasons.push(format!("removes field \"{name}\"")),
            Some(new_f) => {
                if !old_f.required && new_f.required {
                    reasons.push(format!("makes existing optional field \"{name}\" required"));
                }
                check_kind_breaking(name, &old_f.kind, &new_f.kind, &mut reasons);
            }
        }
    }
    for (name, new_f) in &new_by_name {
        if !old_by_name.contains_key(name) && new_f.required {
            reasons.push(format!("adds new required field \"{name}\""));
        }
    }
    reasons
}

fn check_kind_breaking(field_name: &str, old: &Kind, new: &Kind, reasons: &mut Vec<String>) {
    match (old, new) {
        (Kind::Enum { values: old_v }, Kind::Enum { values: new_v }) => {
            let new_set: HashSet<&str> = new_v.iter().map(String::as_str).collect();
            for v in old_v {
                if !new_set.contains(v.as_str()) {
                    reasons.push(format!(
                        "removes enum value \"{v}\" from field \"{field_name}\""
                    ));
                }
            }
        }
        (Kind::Reference { collection: a }, Kind::Reference { collection: b }) if a != b => {
            reasons.push(format!(
                "changes reference target on field \"{field_name}\" from \"{a}\" to \"{b}\""
            ));
        }
        (
            Kind::Array {
                of: a,
                min_items: min_a,
                max_items: max_a,
                unique_items: uniq_a,
            },
            Kind::Array {
                of: b,
                min_items: min_b,
                max_items: max_b,
                unique_items: uniq_b,
            },
        ) => {
            check_kind_breaking(field_name, a, b, reasons);
            if min_a != min_b || max_a != max_b || uniq_a != uniq_b {
                reasons.push(format!("changes array constraints on field \"{field_name}\""));
            }
        }
        (Kind::String { .. }, Kind::String { .. }) if old != new => {
            reasons.push(format!(
                "changes string constraints on field \"{field_name}\""
            ));
        }
        (Kind::Number { .. }, Kind::Number { .. }) if old != new => {
            reasons.push(format!(
                "changes number constraints on field \"{field_name}\""
            ));
        }
        (Kind::Integer { .. }, Kind::Integer { .. }) if old != new => {
            reasons.push(format!(
                "changes integer constraints on field \"{field_name}\""
            ));
        }
        (a, b) if a != b => {
            reasons.push(format!("changes type of field \"{field_name}\""));
        }
        _ => {}
    }
}

/// Checks whether updating `existing` policy to `desired` relaxes agent/field protections.
fn detect_policy_security_downgrades(
    collection: &str,
    existing: Option<&CollectionPolicy>,
    desired: Option<&CollectionPolicy>,
) -> Vec<SecurityWarning> {
    let mut warnings = Vec::new();
    let Some(old) = existing else {
        return warnings;
    };
    let Some(new) = desired else {
        warnings.push(SecurityWarning {
            resource: format!("collections/{collection}"),
            message: "removes explicit collection policy".into(),
        });
        return warnings;
    };

    for (verb, old_v, new_v) in [
        ("create", &old.create, &new.create),
        ("update", &old.update, &new.update),
        ("delete", &old.delete, &new.delete),
    ] {
        if old_v.as_ref().and_then(|v| v.require_proposal.as_ref()).is_some()
            && new_v.as_ref().and_then(|v| v.require_proposal.as_ref()).is_none()
        {
            warnings.push(SecurityWarning {
                resource: format!("collections/{collection}"),
                message: format!("removes `require_proposal` guardrail on `{verb}`"),
            });
        }
        if old_v.as_ref().and_then(|v| v.deny.as_ref()).is_some()
            && new_v.as_ref().and_then(|v| v.deny.as_ref()).is_none()
        {
            warnings.push(SecurityWarning {
                resource: format!("collections/{collection}"),
                message: format!("removes `deny` rule on `{verb}`"),
            });
        }
    }

    for (field, old_fp) in &old.fields {
        let old_hides_from_agent = old_fp
            .read
            .as_deref()
            .is_some_and(|r| r.contains("!actor.is_agent"));
        if old_hides_from_agent {
            let still_hidden = new
                .fields
                .get(field)
                .and_then(|fp| fp.read.as_deref())
                .is_some_and(|r| r.contains("!actor.is_agent"));
            if !still_hidden {
                warnings.push(SecurityWarning {
                    resource: format!("collections/{collection}"),
                    message: format!(
                        "removes `!actor.is_agent` read redaction on field \"{field}\""
                    ),
                });
            }
        }
    }
    warnings
}

fn scope_rank(level: &str) -> u8 {
    match level {
        "read" => 1,
        "extend" => 2,
        "propose" => 3,
        "write" => 4,
        _ => 5,
    }
}

fn detect_agent_security_downgrades(
    agent_id: &str,
    existing_scopes: &[String],
    desired_scopes: &[String],
    existing_ai: &crate::AppAiPolicy,
    desired_ai: Option<&AgentAiPolicyManifest>,
) -> Vec<SecurityWarning> {
    let mut warnings = Vec::new();
    let mut existing_map: HashMap<&str, u8> = HashMap::new();
    for s in existing_scopes {
        if let Some((target, lvl)) = s.split_once(':') {
            let entry = existing_map.entry(target).or_insert(0);
            *entry = (*entry).max(scope_rank(lvl));
        }
    }
    for s in desired_scopes {
        if let Some((target, lvl)) = s.split_once(':') {
            let new_rank = scope_rank(lvl);
            let old_rank = existing_map
                .get(target)
                .or_else(|| existing_map.get("*"))
                .copied()
                .unwrap_or(0);
            if new_rank > old_rank {
                warnings.push(SecurityWarning {
                    resource: format!("apps/{agent_id}"),
                    message: format!("widens scope to `{s}`"),
                });
            }
        }
    }
    if existing_ai.local_only && !desired_ai.is_some_and(|p| p.local_only) {
        warnings.push(SecurityWarning {
            resource: format!("apps/{agent_id}"),
            message: "disables `local_only` AI privacy lock".into(),
        });
    }
    warnings
}

fn row_to_blueprint(row: &rusqlite::Row<'_>) -> rusqlite::Result<BlueprintRecord> {
    let id: String = row.get(0)?;
    let managed_json: String = row.get(6)?;
    let managed_resources: BTreeMap<String, ManagedResourceEntry> =
        serde_json::from_str(&managed_json).unwrap_or_default();
    let spa: i64 = row.get(9)?;
    Ok(BlueprintRecord {
        path: format!("blueprints/{id}"),
        id,
        display_name: row.get(1)?,
        version: row.get(2)?,
        description: row.get(3)?,
        source: row.get(4)?,
        manifest_sha256: row.get(5)?,
        managed_resources,
        site_dir: row.get(7)?,
        site_mount: row.get(8)?,
        site_spa_fallback: spa != 0,
        install_time: row.get(10)?,
        update_time: row.get(11)?,
    })
}

impl Store {
    /// Lists all installed Blueprint records.
    pub fn list_blueprints(&self) -> Result<Vec<BlueprintRecord>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, version, description, source, manifest_sha256,
                    managed_resources_json, site_dir, site_mount, site_spa_fallback,
                    install_time, update_time
             FROM blueprints ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], row_to_blueprint)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Returns one installed Blueprint record by ID.
    pub fn get_blueprint(&self, id: &str) -> Result<BlueprintRecord> {
        let clean = id.trim().strip_prefix("blueprints/").unwrap_or(id.trim());
        let conn = self.conn();
        conn.query_row(
            "SELECT id, display_name, version, description, source, manifest_sha256,
                    managed_resources_json, site_dir, site_mount, site_spa_fallback,
                    install_time, update_time
             FROM blueprints WHERE id = ?1",
            params![clean],
            row_to_blueprint,
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("blueprints/{clean} not found")))
    }

    fn count_live_records(&self, collection: &str) -> Result<i64> {
        let conn = self.conn();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM records WHERE collection = ?1 AND delete_time IS NULL",
            params![collection],
            |r| r.get(0),
        )?;
        Ok(count)
    }

    fn record_exists_by_path(&self, path: &str) -> Result<bool> {
        let conn = self.conn();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM records WHERE path = ?1 AND delete_time IS NULL",
                params![path],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Computes a dry-run reconciliation plan and conflict report for `manifest`.
    pub fn plan_blueprint(&self, manifest: &ManifestV1, opts: &PlanOptions) -> Result<BlueprintPlan> {
        validate_manifest_structure(manifest)?;

        let all_blueprints = self.list_blueprints()?;
        let existing_blueprint = all_blueprints.iter().find(|p| p.id == manifest.blueprint.id);

        // Map every managed resource owned by OTHER blueprints so we catch ownership collisions.
        let mut owned_by_other: HashMap<String, String> = HashMap::new();
        for p in &all_blueprints {
            if p.id == manifest.blueprint.id {
                continue;
            }
            for key in p.managed_resources.keys() {
                owned_by_other.insert(key.clone(), p.id.clone());
            }
        }

        let prev_managed: BTreeMap<String, ManagedResourceEntry> = existing_blueprint
            .map(|p| p.managed_resources.clone())
            .unwrap_or_default();

        let mut items = Vec::new();
        let mut conflicts = Vec::new();
        let mut security_warnings = Vec::new();
        let mut external_webhooks = Vec::new();

        // Site mount collision check.
        let effective_site_mount = manifest
            .site
            .as_ref()
            .map(|s| opts.mount_override.unwrap_or(s.mount));
        if effective_site_mount == Some(SiteMount::Root) {
            for other in &all_blueprints {
                if other.id != manifest.blueprint.id && other.site_mount == "root" {
                    conflicts.push(PlanConflict {
                        kind: ConflictKind::SiteMountCollision,
                        resource: "site".into(),
                        message: format!(
                            "root site mount `/` is already claimed by blueprint \"{}\"",
                            other.id
                        ),
                        resolution: "install with `--mount app` or unmount the existing root blueprint"
                            .into(),
                    });
                }
            }
        }

        // Order collections topologically (parents and reference targets first) and validate upfront.
        let ordered_colls = order_collections_topologically(&manifest.collections);

        let mut planned_collection_names: HashSet<String> = self
            .collections()?
            .into_iter()
            .map(|c| c.name)
            .collect();
        for (name, _) in &ordered_colls {
            planned_collection_names.insert((*name).clone());
        }

        let mut desired_keys: HashSet<String> = HashSet::new();

        // 0. Optional Auth v2 settings (`auth:`)
        if let Some(auth_spec) = &manifest.auth {
            let live_auth = self.auth_settings()?;
            let mut changes = Vec::new();
            if let Some(mode) = auth_spec.signup_mode {
                if mode != live_auth.signup_mode {
                    if matches!(
                        live_auth.signup_mode,
                        crate::SignupMode::Closed | crate::SignupMode::InviteOnly
                    ) && mode == crate::SignupMode::Open
                    {
                        let warn = SecurityWarning {
                            resource: "auth/settings".into(),
                            message: format!(
                                "widens auth.signup_mode from \"{}\" to \"open\"",
                                live_auth.signup_mode.as_str()
                            ),
                        };
                        if !opts.allow_security_changes {
                            conflicts.push(PlanConflict {
                                kind: ConflictKind::SecurityDowngrade,
                                resource: warn.resource.clone(),
                                message: warn.message.clone(),
                                resolution:
                                    "review auth.signup_mode change and pass --allow-security-changes"
                                        .into(),
                            });
                        }
                        security_warnings.push(warn);
                    }
                    changes.push(format!("signup_mode={}", mode.as_str()));
                }
            }
            if let Some(min_len) = auth_spec.password_min_length {
                if min_len != live_auth.password_min_length {
                    changes.push(format!("password_min_length={min_len}"));
                }
            }
            if let Some(req_verif) = auth_spec.require_email_verification {
                if req_verif != live_auth.require_email_verification {
                    changes.push(format!("require_email_verification={req_verif}"));
                }
            }
            if let Some(passkeys) = auth_spec.allow_passkeys {
                if passkeys != live_auth.allow_passkeys {
                    changes.push(format!("allow_passkeys={passkeys}"));
                }
            }
            items.push(PlanItem {
                resource: "auth/settings".into(),
                action: if changes.is_empty() {
                    PlanAction::Unchanged
                } else {
                    PlanAction::Update
                },
                detail: if changes.is_empty() {
                    "unchanged".into()
                } else {
                    format!("update auth ({})", changes.join(", "))
                },
            });
        }

        // 1. Collections
        for (name, spec) in &ordered_colls {
            let key = format!("collections/{name}");
            desired_keys.insert(key.clone());

            if *name == "users" {
                // Built-in users collection: additive field merge only.
                let live_users = self.collection("users")?;
                let mut merged = live_users.clone();
                let mut changed = false;
                for f in &spec.fields {
                    if let Some(existing_f) = merged.fields.iter().find(|ef| ef.name == f.name) {
                        if existing_f.kind != f.kind {
                            return Err(Error::invalid(format!(
                                "cannot change built-in users field \"{}\" type",
                                f.name
                            )));
                        }
                    } else {
                        merged.fields.push(f.clone());
                        changed = true;
                    }
                }
                if let Some(pol) = &spec.policy {
                    if merged.policy.as_ref() != Some(pol) {
                        let warns = detect_policy_security_downgrades(
                            "users",
                            merged.policy.as_ref(),
                            Some(pol),
                        );
                        if !warns.is_empty() && !opts.allow_security_changes {
                            for w in &warns {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::SecurityDowngrade,
                                    resource: w.resource.clone(),
                                    message: w.message.clone(),
                                    resolution: "review policy change and pass --allow-security-changes"
                                        .into(),
                                });
                            }
                        }
                        security_warnings.extend(warns);
                        merged.policy = Some(pol.clone());
                        changed = true;
                    }
                }
                items.push(PlanItem {
                    resource: key,
                    action: if changed {
                        PlanAction::Update
                    } else {
                        PlanAction::Unchanged
                    },
                    detail: if changed {
                        "merge additive fields/policy into built-in users".into()
                    } else {
                        "unchanged".into()
                    },
                });
                continue;
            }

            let raw_coll = collection_from_manifest(name, spec);
            let normalized = schema::normalize_collection_spec(&raw_coll)?;
            if let Some(pol) = &normalized.policy {
                pol.validate()?;
            }
            for target in schema::reference_targets(&normalized) {
                if target != "users"
                    && target != "blobs"
                    && target != normalized.name
                    && !planned_collection_names.contains(target)
                {
                    return Err(Error::invalid(format!(
                        "collection \"{name}\" references unknown collection \"{target}\""
                    )));
                }
            }

            let desired_h = collection_hash(&normalized);
            if let Some(other_blueprint) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other_blueprint}\""),
                    resolution: "rename collection in manifest or uninstall the conflicting blueprint"
                        .into(),
                });
                continue;
            }

            match self.collection(name) {
                Err(Error::NotFound(_)) => {
                    items.push(PlanItem {
                        resource: key,
                        action: PlanAction::Create,
                        detail: format!("create ({} fields)", normalized.fields.len()),
                    });
                }
                Ok(live) => {
                    if normalized.parent != live.parent {
                        return Err(Error::invalid(format!(
                            "cannot change collection \"{name}\" parent after creation"
                        )));
                    }
                    let mut effective_desired = normalized.clone();
                    if effective_desired.id_prefix.is_empty() {
                        effective_desired.id_prefix = live.id_prefix.clone();
                    }
                    if effective_desired.type_name.is_empty() {
                        effective_desired.type_name = live.type_name.clone();
                    }
                    let effective_desired = schema::normalize_collection_spec(&effective_desired)?;
                    let eff_hash = collection_hash(&effective_desired);
                    let live_h = collection_hash(&live);

                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "collection already exists and is not managed by this blueprint"
                                .into(),
                            resolution: "pass --adopt to manage existing collection with this blueprint"
                                .into(),
                        });
                        continue;
                    }

                    if live_h == eff_hash || live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                        continue;
                    }

                    // 3-way drift check: if managed before and live diverged from last_applied.
                    if let Some(prev) = prev_managed.get(&key) {
                        if live_h != prev.last_applied_hash && !opts.force_conflicts {
                            conflicts.push(PlanConflict {
                                kind: ConflictKind::ManualDrift,
                                resource: key.clone(),
                                message: "modified in Console/API since last blueprint apply".into(),
                                resolution:
                                    "run `homestead export` to adopt live edits or pass --force-conflicts"
                                        .into(),
                            });
                        }
                    }

                    // Breaking schema evolution check on non-empty collections.
                    let breaking = detect_breaking_schema_changes(&live, &effective_desired);
                    if !breaking.is_empty() {
                        let live_count = self.count_live_records(name)?;
                        if live_count > 0 && !opts.allow_breaking {
                            conflicts.push(PlanConflict {
                                kind: ConflictKind::BreakingSchemaChange,
                                resource: key.clone(),
                                message: format!(
                                    "{} ({live_count} live record(s) exist)",
                                    breaking.join("; ")
                                ),
                                resolution: "migrate existing records or pass --allow-breaking"
                                    .into(),
                            });
                        }
                    }

                    // Policy security downgrade check.
                    let warns = detect_policy_security_downgrades(
                        name,
                        live.policy.as_ref(),
                        effective_desired.policy.as_ref(),
                    );
                    if !warns.is_empty() && !opts.allow_security_changes {
                        for w in &warns {
                            conflicts.push(PlanConflict {
                                kind: ConflictKind::SecurityDowngrade,
                                resource: w.resource.clone(),
                                message: w.message.clone(),
                                resolution: "review policy change and pass --allow-security-changes"
                                    .into(),
                            });
                        }
                    }
                    security_warnings.extend(warns);

                    items.push(PlanItem {
                        resource: key,
                        action: PlanAction::Update,
                        detail: format!("update schema/policy ({} fields)", effective_desired.fields.len()),
                    });
                }
                Err(e) => return Err(e),
            }
        }

        // 2. Groups
        let mut planned_groups: HashSet<String> = self
            .list_groups()?
            .into_iter()
            .map(|g| g.id)
            .collect();
        for id in manifest.groups.keys() {
            planned_groups.insert(id.clone());
        }
        for (id, spec) in &manifest.groups {
            let key = format!("groups/{id}");
            desired_keys.insert(key.clone());
            let mut desired_members: Vec<(String, String, Option<String>)> = Vec::new();
            for entry in &spec.members {
                let (member_path, role, expire_time) = entry.normalized()?;
                if let Some(target_gid) = member_path.strip_prefix("groups/") {
                    if !planned_groups.contains(target_gid) {
                        return Err(Error::invalid(format!(
                            "groups/{id}.members references unknown group \"{member_path}\""
                        )));
                    }
                }
                desired_members.push((member_path, role, expire_time));
            }
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct group id".into(),
                });
                continue;
            }
            let display_name = if spec.display_name.trim().is_empty() {
                id.as_str()
            } else {
                spec.display_name.as_str()
            };
            let desired_h = group_hash(display_name, &spec.description);
            match self.get_group(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: if desired_members.is_empty() {
                        format!("create group \"{display_name}\"")
                    } else {
                        format!(
                            "create group \"{display_name}\" ({} declared member(s))",
                            desired_members.len()
                        )
                    },
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "group already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing group".into(),
                        });
                        continue;
                    }
                    let live_h = group_hash(&live.display_name, &live.description);
                    let live_members = self.list_group_members(id)?;
                    let members_need_sync = desired_members.iter().any(|(m, r, exp)| {
                        !live_members.iter().any(|lm| {
                            lm.member == *m && lm.role == *r && lm.expire_time == *exp
                        })
                    });
                    if live_h == desired_h && !members_need_sync {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if live_h != desired_h {
                            if let Some(prev) = prev_managed.get(&key) {
                                if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                    conflicts.push(PlanConflict {
                                        kind: ConflictKind::ManualDrift,
                                        resource: key.clone(),
                                        message: "group modified since last blueprint apply".into(),
                                        resolution: "pass --force-conflicts to overwrite".into(),
                                    });
                                }
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: if live_h == desired_h {
                                format!("sync declared members for group \"{display_name}\"")
                            } else {
                                format!("update group \"{display_name}\"")
                            },
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 3. Workers
        let mut planned_workers: HashSet<String> = self
            .list_workers()?
            .into_iter()
            .map(|w| w.id)
            .collect();
        for (id, spec) in &manifest.workers {
            planned_workers.insert(id.clone());
            let key = format!("workers/{id}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct worker id".into(),
                });
                continue;
            }
            let display_name = if spec.display_name.trim().is_empty() {
                id.as_str()
            } else {
                spec.display_name.as_str()
            };
            let desired_h = worker_hash(display_name, &spec.description);
            match self.get_worker(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!("create worker \"{display_name}\" (mints token)"),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "worker already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing worker".into(),
                        });
                        continue;
                    }
                    let live_h = worker_hash(&live.display_name, &live.description);
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "worker modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update worker \"{display_name}\""),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 4. Agents / Apps
        for (id, spec) in &manifest.agents {
            let key = format!("apps/{id}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct agent id".into(),
                });
                continue;
            }
            let display_name = if spec.display_name.trim().is_empty() {
                id.as_str()
            } else {
                spec.display_name.as_str()
            };
            if let Some(cel) = spec.cel_constraint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                crate::policy::validate_policy_expr(cel, crate::access::RecordVerb::Update)
                    .map_err(|e| {
                        Error::invalid(format!("agents/{id} has invalid cel_constraint: {e}"))
                    })?;
            }
            for g in normalize_group_ids(&spec.groups) {
                if !manifest.groups.contains_key(&g) && self.get_group(&g).is_err() {
                    return Err(Error::invalid(format!(
                        "agents/{id} references unknown group \"groups/{g}\""
                    )));
                }
            }
            let desired_h = agent_hash(
                display_name,
                spec.kind,
                &spec.scopes,
                &spec.groups,
                spec.cel_constraint.as_deref(),
                spec.ai_policy.as_ref(),
                spec.write_limits.as_ref(),
            );
            match self.app(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!(
                        "create {} \"{display_name}\" ({} scopes; mints token)",
                        spec.kind.as_str(),
                        spec.scopes.len()
                    ),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "app/agent already exists and is not managed by this blueprint"
                                .into(),
                            resolution: "pass --adopt to manage existing app/agent".into(),
                        });
                        continue;
                    }
                    let live_ai = self.app_ai_policy(id)?;
                    let live_ai_spec = if live_ai.local_only
                        || live_ai.daily_call_limit.is_some()
                        || live_ai.daily_token_limit.is_some()
                    {
                        Some(AgentAiPolicyManifest {
                            local_only: live_ai.local_only,
                            daily_call_limit: live_ai.daily_call_limit,
                            daily_token_limit: live_ai.daily_token_limit,
                        })
                    } else {
                        None
                    };
                    let live_wl = self.get_agent_write_limits(id)?.map(|wl| {
                        crate::guardrails::SetAgentWriteLimitsInput {
                            max_writes_per_hour: wl.max_writes_per_hour,
                            max_deletes_per_day: wl.max_deletes_per_day,
                            on_limit: Some(wl.on_limit),
                        }
                    });
                    let live_groups = self.direct_groups_for_member(&format!("apps/{id}"))?;
                    let live_h = agent_hash(
                        &live.display_name,
                        live.client_kind,
                        &live.scopes,
                        &live_groups,
                        spec.cel_constraint.as_deref(),
                        live_ai_spec.as_ref(),
                        live_wl.as_ref(),
                    );
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "app/agent modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        let warns = detect_agent_security_downgrades(
                            id,
                            &live.scopes,
                            &spec.scopes,
                            &live_ai,
                            spec.ai_policy.as_ref(),
                        );
                        if !warns.is_empty() && !opts.allow_security_changes {
                            for w in &warns {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::SecurityDowngrade,
                                    resource: w.resource.clone(),
                                    message: w.message.clone(),
                                    resolution:
                                        "review scope/AI change and pass --allow-security-changes"
                                            .into(),
                                });
                            }
                        }
                        security_warnings.extend(warns);
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update {} \"{display_name}\"", spec.kind.as_str()),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 5. Hooks
        for (id, spec) in &manifest.hooks {
            let allow_proposals_coll =
                spec.event.is_proposal_event() && spec.collection == "proposals";
            let allow_auth_coll = spec.event.is_auth_event() && spec.collection == "auth";
            if spec.collection != "*"
                && !allow_proposals_coll
                && !allow_auth_coll
                && !planned_collection_names.contains(&spec.collection)
            {
                return Err(Error::invalid(format!(
                    "hooks/{id} references unknown collection \"{}\"",
                    spec.collection
                )));
            }
            if let Some(w) = &spec.worker {
                let clean_w = w.strip_prefix("workers/").unwrap_or(w);
                if !planned_workers.contains(clean_w) {
                    return Err(Error::invalid(format!(
                        "hooks/{id} references unknown worker \"{clean_w}\""
                    )));
                }
            }
            if let Some(url) = &spec.http_url {
                external_webhooks.push(format!("hooks/{id} -> {url}"));
            }
            let key = format!("hooks/{id}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct hook id".into(),
                });
                continue;
            }
            let desired_h = hook_hash(spec);
            match self.get_hook(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!("create {} hook on {}", spec.event.as_str(), spec.collection),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "hook already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing hook".into(),
                        });
                        continue;
                    }
                    let live_h = live_hook_hash(&live);
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "hook modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update hook on {}", spec.collection),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 6. Actions
        let mut planned_actions: HashSet<String> = self
            .list_actions(None)?
            .into_iter()
            .map(|a| a.id)
            .collect();
        for (id, spec) in &manifest.actions {
            planned_actions.insert(id.clone());
            if let Some(coll) = &spec.collection {
                if !planned_collection_names.contains(coll) {
                    return Err(Error::invalid(format!(
                        "actions/{id} references unknown collection \"{coll}\""
                    )));
                }
            }
            if let Some(w) = &spec.worker {
                let clean_w = w.strip_prefix("workers/").unwrap_or(w);
                if !planned_workers.contains(clean_w) {
                    return Err(Error::invalid(format!(
                        "actions/{id} references unknown worker \"{clean_w}\""
                    )));
                }
            }
            if let Some(url) = &spec.http_url {
                external_webhooks.push(format!("actions/{id} -> {url}"));
            }
            let key = format!("actions/{id}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct action id".into(),
                });
                continue;
            }
            let desired_h = action_hash(spec);
            match self.get_action(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!("create action :{}", spec.name),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "action already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing action".into(),
                        });
                        continue;
                    }
                    let live_h = live_action_hash(&live);
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "action modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update action :{}", spec.name),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 6b. MCP Prompts
        for (name, spec) in &manifest.mcp_prompts {
            if !is_valid_prompt_name(name) {
                return Err(Error::invalid(format!(
                    "mcp_prompts/{name} has invalid name (must start with lowercase letter and contain only a-z, 0-9, _ or -)"
                )));
            }
            if spec.template.trim().is_empty() {
                return Err(Error::invalid(format!(
                    "mcp_prompts/{name} template cannot be empty"
                )));
            }
            let key = format!("mcp_prompts/{name}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct prompt name".into(),
                });
                continue;
            }
            let desired_h = mcp_prompt_hash(spec);
            match self.get_mcp_prompt(name) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!("create MCP prompt \"{name}\""),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "MCP prompt already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing prompt".into(),
                        });
                        continue;
                    }
                    let live_h = mcp_prompt_hash(&McpPromptManifest {
                        description: live.description,
                        arguments: live.arguments,
                        template: live.template,
                    });
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "MCP prompt modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update MCP prompt \"{name}\""),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 6c. Schedules
        for (id, spec) in &manifest.schedules {
            if let Some(a) = &spec.action {
                let clean_a = a.strip_prefix("actions/").unwrap_or(a);
                if !planned_actions.contains(clean_a) {
                    return Err(Error::invalid(format!(
                        "schedules/{id} references unknown action \"{clean_a}\""
                    )));
                }
            }
            if let Some(w) = &spec.worker {
                let clean_w = w.strip_prefix("workers/").unwrap_or(w);
                if !planned_workers.contains(clean_w) {
                    return Err(Error::invalid(format!(
                        "schedules/{id} references unknown worker \"{clean_w}\""
                    )));
                }
            }
            if let Some(url) = &spec.http_url {
                external_webhooks.push(format!("schedules/{id} -> {url}"));
            }
            let key = format!("schedules/{id}");
            desired_keys.insert(key.clone());
            if let Some(other) = owned_by_other.get(&key) {
                conflicts.push(PlanConflict {
                    kind: ConflictKind::OwnershipCollision,
                    resource: key,
                    message: format!("already owned by blueprint \"{other}\""),
                    resolution: "use a distinct schedule id".into(),
                });
                continue;
            }
            let desired_h = schedule_hash(spec);
            match self.get_schedule(id) {
                Err(Error::NotFound(_)) => items.push(PlanItem {
                    resource: key,
                    action: PlanAction::Create,
                    detail: format!("create schedule ({})", spec.cron_expr),
                }),
                Ok(live) => {
                    if !prev_managed.contains_key(&key) && !opts.adopt {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::OwnershipCollision,
                            resource: key,
                            message: "schedule already exists and is not managed by this blueprint".into(),
                            resolution: "pass --adopt to manage existing schedule".into(),
                        });
                        continue;
                    }
                    let live_h = live_schedule_hash(&live);
                    if live_h == desired_h {
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Unchanged,
                            detail: "unchanged".into(),
                        });
                    } else {
                        if let Some(prev) = prev_managed.get(&key) {
                            if live_h != prev.last_applied_hash && !opts.force_conflicts {
                                conflicts.push(PlanConflict {
                                    kind: ConflictKind::ManualDrift,
                                    resource: key.clone(),
                                    message: "schedule modified since last blueprint apply".into(),
                                    resolution: "pass --force-conflicts to overwrite".into(),
                                });
                            }
                        }
                        items.push(PlanItem {
                            resource: key,
                            action: PlanAction::Update,
                            detail: format!("update schedule ({})", spec.cron_expr),
                        });
                    }
                }
                Err(e) => return Err(e),
            }
        }

        // 7. Seed records (create-if-absent unless reset_seed is set)
        for (coll, rows) in &manifest.seed {
            if !planned_collection_names.contains(coll) {
                return Err(Error::invalid(format!(
                    "seed references unknown collection \"{coll}\""
                )));
            }
            let seg = crate::paths::collection_segment(coll);
            for row in rows {
                let obj = row.as_object().expect("validated object");
                let rec_id = obj.get("id").and_then(|v| v.as_str()).expect("validated id");
                let parent = obj.get("parent").and_then(|v| v.as_str()).unwrap_or("");
                let path = crate::paths::join_resource_path(parent, seg, rec_id);
                let exists = self.record_exists_by_path(&path)?;
                if exists {
                    items.push(PlanItem {
                        resource: format!("seed/{path}"),
                        action: if opts.reset_seed {
                            PlanAction::Update
                        } else {
                            PlanAction::Skip
                        },
                        detail: if opts.reset_seed {
                            "overwrite seed record (--reset-seed)".into()
                        } else {
                            "already exists (skipped)".into()
                        },
                    });
                } else {
                    items.push(PlanItem {
                        resource: format!("seed/{path}"),
                        action: PlanAction::Create,
                        detail: "create seed record".into(),
                    });
                }
            }
        }

        // 8. Resources previously owned by this blueprint that were removed from the manifest.
        let removed_keys: Vec<String> = prev_managed
            .keys()
            .filter(|k| !desired_keys.contains(*k))
            .cloned()
            .collect();

        // Collect collections slated for prune so we can validate external references cleanly.
        let pruned_colls: HashSet<String> = if opts.prune {
            removed_keys
                .iter()
                .filter_map(|k| k.strip_prefix("collections/").map(str::to_string))
                .filter(|c| c != "users")
                .collect()
        } else {
            HashSet::new()
        };
        let pruned_hooks: HashSet<String> = if opts.prune {
            removed_keys
                .iter()
                .filter_map(|k| k.strip_prefix("hooks/").map(str::to_string))
                .collect()
        } else {
            HashSet::new()
        };
        let pruned_actions: HashSet<String> = if opts.prune {
            removed_keys
                .iter()
                .filter_map(|k| k.strip_prefix("actions/").map(str::to_string))
                .collect()
        } else {
            HashSet::new()
        };

        let all_live_colls = self.collections()?;
        let all_live_hooks = self.list_hooks(None, None)?;
        let all_live_actions = self.list_actions(None)?;

        for key in &removed_keys {
            if let Some(coll) = key.strip_prefix("collections/") {
                if coll == "users" {
                    continue;
                }
                if self.collection(coll).is_err() {
                    continue;
                }
                let live_count = self.count_live_records(coll)?;
                if !opts.prune {
                    items.push(PlanItem {
                        resource: key.clone(),
                        action: PlanAction::Retained,
                        detail: format!(
                            "removed from manifest (retained: {live_count} records; pass --prune to delete)"
                        ),
                    });
                    continue;
                }
                // Check external collection Reference pointers.
                for other in &all_live_colls {
                    if other.name == coll || pruned_colls.contains(&other.name) {
                        continue;
                    }
                    if schema::reference_targets(other).contains(&coll) {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::PruneBlocked,
                            resource: key.clone(),
                            message: format!(
                                "collection \"{coll}\" is still referenced by \"{}\"",
                                other.name
                            ),
                            resolution: "remove the reference field first or omit --prune".into(),
                        });
                    }
                }
                // Check non-pruned hooks/actions targeting this collection.
                for h in &all_live_hooks {
                    if h.collection == coll && !pruned_hooks.contains(&h.id) {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::PruneBlocked,
                            resource: key.clone(),
                            message: format!(
                                "hook \"hooks/{}\" still targets collection \"{coll}\"",
                                h.id
                            ),
                            resolution: "remove the hook first or omit --prune".into(),
                        });
                    }
                }
                for a in &all_live_actions {
                    if a.collection.as_deref() == Some(coll) && !pruned_actions.contains(&a.id) {
                        conflicts.push(PlanConflict {
                            kind: ConflictKind::PruneBlocked,
                            resource: key.clone(),
                            message: format!(
                                "action \"actions/{}\" still targets collection \"{coll}\"",
                                a.id
                            ),
                            resolution: "remove the action first or omit --prune".into(),
                        });
                    }
                }
                // Check live records unless force_delete_data is set.
                if live_count > 0 && !opts.force_delete_data {
                    conflicts.push(PlanConflict {
                        kind: ConflictKind::PruneBlocked,
                        resource: key.clone(),
                        message: format!("collection \"{coll}\" still has {live_count} live record(s)"),
                        resolution: "pass --prune --force-delete-data to delete records and collection"
                            .into(),
                    });
                } else {
                    items.push(PlanItem {
                        resource: key.clone(),
                        action: PlanAction::Prune,
                        detail: if live_count > 0 {
                            format!("delete collection and {live_count} record(s)")
                        } else {
                            "delete empty collection".into()
                        },
                    });
                }
            } else if !opts.prune {
                items.push(PlanItem {
                    resource: key.clone(),
                    action: PlanAction::Retained,
                    detail: "removed from manifest (retained; pass --prune to delete)".into(),
                });
            } else {
                items.push(PlanItem {
                    resource: key.clone(),
                    action: PlanAction::Prune,
                    detail: "delete removed resource".into(),
                });
            }
        }

        let manifest_sha256 = canonical_hash(manifest);
        let blueprint_name = if manifest.blueprint.name.trim().is_empty() {
            manifest.blueprint.id.clone()
        } else {
            manifest.blueprint.name.clone()
        };

        Ok(BlueprintPlan {
            blueprint_id: manifest.blueprint.id.clone(),
            blueprint_name,
            version: manifest.blueprint.version.clone(),
            manifest_sha256,
            items,
            conflicts,
            security_warnings,
            external_webhooks,
            effective_site_mount,
        })
    }

    /// Reconciles `manifest` against SQLite. Fails with `409 Conflict` and writes nothing
    /// if any blocking conflict exists.
    pub fn apply_blueprint(
        &self,
        manifest: &ManifestV1,
        opts: &PlanOptions,
        actor: &str,
    ) -> Result<ApplyBlueprintResult> {
        let plan = self.plan_blueprint(manifest, opts)?;
        if plan.has_blocking_conflicts() {
            let mut field_errors = BTreeMap::new();
            for c in &plan.conflicts {
                field_errors.insert(
                    c.resource.clone(),
                    format!("{} ({})", c.message, c.resolution),
                );
            }
            return Err(Error::Problem {
                status: 409,
                title: "Blueprint Conflict".into(),
                detail: format!(
                    "{} conflict(s) blocked applying blueprint \"{}\"; no changes were written",
                    plan.conflicts.len(),
                    manifest.blueprint.id
                ),
                field_errors: Some(field_errors),
            });
        }

        let existing_blueprint = self.get_blueprint(&manifest.blueprint.id).ok();
        let prev_managed: BTreeMap<String, ManagedResourceEntry> = existing_blueprint
            .as_ref()
            .map(|p| p.managed_resources.clone())
            .unwrap_or_default();
        let mut next_managed: BTreeMap<String, ManagedResourceEntry> = BTreeMap::new();
        let mut minted_credentials = Vec::new();

        // 0. Optional Auth v2 settings (`auth:`)
        if let Some(auth_spec) = &manifest.auth {
            let live_auth = self.auth_settings()?;
            let needs_update = auth_spec
                .signup_mode
                .is_some_and(|m| m != live_auth.signup_mode)
                || auth_spec
                    .password_min_length
                    .is_some_and(|n| n != live_auth.password_min_length)
                || auth_spec
                    .require_email_verification
                    .is_some_and(|v| v != live_auth.require_email_verification)
                || auth_spec
                    .allow_passkeys
                    .is_some_and(|v| v != live_auth.allow_passkeys);
            if needs_update {
                self.update_auth_settings(
                    crate::AuthSettingsPatch {
                        signup_mode: auth_spec.signup_mode,
                        password_min_length: auth_spec.password_min_length,
                        require_email_verification: auth_spec.require_email_verification,
                        allow_passkeys: auth_spec.allow_passkeys,
                        oauth_providers: None,
                    },
                    actor,
                )?;
            }
        }

        // 1. Collections (topological: parents and reference targets first)
        let ordered_colls = order_collections_topologically(&manifest.collections);
        for (name, spec) in &ordered_colls {
            let key = format!("collections/{name}");
            if *name == "users" {
                let mut merged = self.collection("users")?;
                let mut changed = false;
                for f in &spec.fields {
                    if !merged.fields.iter().any(|ef| ef.name == f.name) {
                        merged.fields.push(f.clone());
                        changed = true;
                    }
                }
                if let Some(pol) = &spec.policy {
                    if merged.policy.as_ref() != Some(pol) {
                        merged.policy = Some(pol.clone());
                        changed = true;
                    }
                }
                let final_users = if changed {
                    self.update_collection(&merged, actor)?
                } else {
                    merged
                };
                next_managed.insert(
                    key,
                    ManagedResourceEntry {
                        last_applied_hash: collection_hash(&final_users),
                        orphaned: false,
                    },
                );
                continue;
            }

            let raw_coll = collection_from_manifest(name, spec);
            let final_coll = match self.collection(name) {
                Err(Error::NotFound(_)) => self.register_collection(&raw_coll, actor)?,
                Ok(live) => {
                    let mut updated_spec = raw_coll;
                    if updated_spec.id_prefix.is_empty() {
                        updated_spec.id_prefix = live.id_prefix.clone();
                    }
                    if updated_spec.type_name.is_empty() {
                        updated_spec.type_name = live.type_name.clone();
                    }
                    let norm = schema::normalize_collection_spec(&updated_spec)?;
                    if collection_hash(&norm) == collection_hash(&live) {
                        live
                    } else {
                        self.update_collection(&norm, actor)?
                    }
                }
                Err(e) => return Err(e),
            };
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: collection_hash(&final_coll),
                    orphaned: false,
                },
            );
        }

        // 2. Groups
        for (id, spec) in &manifest.groups {
            let key = format!("groups/{id}");
            let display_name = if spec.display_name.trim().is_empty() {
                id.clone()
            } else {
                spec.display_name.clone()
            };
            match self.get_group(id) {
                Err(Error::NotFound(_)) => {
                    self.create_group(CreateGroupInput {
                        id: id.clone(),
                        display_name: display_name.clone(),
                        description: spec.description.clone(),
                    })?;
                }
                Ok(live) => {
                    if group_hash(&live.display_name, &live.description)
                        != group_hash(&display_name, &spec.description)
                    {
                        self.update_group(
                            id,
                            Some(display_name.as_str()),
                            Some(spec.description.as_str()),
                        )?;
                    }
                }
                Err(e) => return Err(e),
            }
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: group_hash(&display_name, &spec.description),
                    orphaned: false,
                },
            );
        }
        // 2b. Reconcile declared group memberships (second pass so nested group targets exist)
        for (id, spec) in &manifest.groups {
            for entry in &spec.members {
                let (member, role, expire_time) = entry.normalized()?;
                self.add_group_member(
                    id,
                    crate::AddGroupMemberInput {
                        member,
                        role: Some(role),
                        expire_time,
                    },
                )?;
            }
        }

        // 3. Workers
        for (id, spec) in &manifest.workers {
            let key = format!("workers/{id}");
            let display_name = if spec.display_name.trim().is_empty() {
                id.clone()
            } else {
                spec.display_name.clone()
            };
            match self.get_worker(id) {
                Err(Error::NotFound(_)) => {
                    let created = self.create_worker(CreateWorkerInput {
                        id: Some(id.clone()),
                        display_name: display_name.clone(),
                        description: spec.description.clone(),
                        metadata: None,
                    })?;
                    minted_credentials.push(MintedCredential {
                        kind: "worker".into(),
                        id: created.worker.id,
                        path: created.worker.path,
                        token: created.token,
                    });
                }
                Ok(live) => {
                    if worker_hash(&live.display_name, &live.description)
                        != worker_hash(&display_name, &spec.description)
                    {
                        self.update_worker(
                            id,
                            UpdateWorkerInput {
                                display_name: Some(display_name.clone()),
                                description: Some(spec.description.clone()),
                                disabled: None,
                                metadata: None,
                            },
                        )?;
                    }
                }
                Err(e) => return Err(e),
            }
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: worker_hash(&display_name, &spec.description),
                    orphaned: false,
                },
            );
        }

        // 4. Agents / Apps
        for (id, spec) in &manifest.agents {
            let key = format!("apps/{id}");
            let display_name = if spec.display_name.trim().is_empty() {
                id.clone()
            } else {
                spec.display_name.clone()
            };
            let is_new = match self.app(id) {
                Err(Error::NotFound(_)) => {
                    let app = self.create_app_with_kind(
                        Some(id),
                        &display_name,
                        spec.scopes.clone(),
                        spec.kind,
                    )?;
                    let issued = if let Some(cel) = spec
                        .cel_constraint
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        self.issue_app_token_with_options(
                            &app.id,
                            crate::IssueTokenOptions {
                                cel_constraint: Some(cel.to_string()),
                                ..Default::default()
                            },
                        )?
                    } else {
                        self.issue_app_token(&app.id)?
                    };
                    minted_credentials.push(MintedCredential {
                        kind: spec.kind.as_str().into(),
                        id: app.id,
                        path: app.path,
                        token: issued.token,
                    });
                    true
                }
                Ok(live) => {
                    if live.display_name != display_name.trim() || live.scopes != spec.scopes {
                        self.update_app(id, &display_name, spec.scopes.clone())?;
                    }
                    false
                }
                Err(e) => return Err(e),
            };
            if let Some(ai_pol) = &spec.ai_policy {
                self.set_app_ai_policy(
                    id,
                    Some(ai_pol.local_only),
                    Some(ai_pol.daily_call_limit),
                    Some(ai_pol.daily_token_limit),
                )?;
            } else if !is_new {
                self.set_app_ai_policy(id, Some(false), Some(None), Some(None))?;
            }
            if let Some(wl) = &spec.write_limits {
                self.set_agent_write_limits(id, wl.clone())?;
            } else if !is_new {
                self.delete_agent_write_limits(id)?;
            }
            // Reconcile group memberships for this app/agent.
            let desired_groups: HashSet<String> =
                normalize_group_ids(&spec.groups).into_iter().collect();
            let member_path = format!("apps/{id}");
            for g in &desired_groups {
                let _ = self.add_group_member(
                    g,
                    crate::AddGroupMemberInput {
                        member: member_path.clone(),
                        role: Some("member".into()),
                        expire_time: None,
                    },
                );
            }
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: agent_hash(
                        &display_name,
                        spec.kind,
                        &spec.scopes,
                        &spec.groups,
                        spec.cel_constraint.as_deref(),
                        spec.ai_policy.as_ref(),
                        spec.write_limits.as_ref(),
                    ),
                    orphaned: false,
                },
            );
        }

        // 5. Hooks
        for (id, spec) in &manifest.hooks {
            let key = format!("hooks/{id}");
            let transport = if spec.worker.is_some() {
                TransportKind::Pull
            } else if spec.ai.is_some() {
                TransportKind::Ai
            } else {
                TransportKind::Http
            };
            let worker_id = spec
                .worker
                .as_deref()
                .map(|w| w.strip_prefix("workers/").unwrap_or(w).to_string());
            let final_hook = match self.get_hook(id) {
                Err(Error::NotFound(_)) => self.create_hook(CreateHookInput {
                    id: Some(id.clone()),
                    display_name: spec.display_name.clone(),
                    description: spec.description.clone(),
                    collection: spec.collection.clone(),
                    event: spec.event,
                    priority: spec.priority,
                    enabled: spec.enabled,
                    filter_cel: spec.filter_cel.clone(),
                    transport,
                    worker_id,
                    http_url: spec.http_url.clone(),
                    http_secret: spec.http_secret.clone(),
                    http_headers: spec.http_headers.clone(),
                    ai_config: spec.ai.clone(),
                    timeout_ms: spec.timeout_ms,
                    failure_policy: spec.failure_policy,
                    max_attempts: spec.max_attempts,
                    recheck_on_approval: spec.recheck_on_approval,
                    token_mode: spec.token_mode,
                    token_scopes: spec.token_scopes.clone(),
                    allow_self_trigger: spec.allow_self_trigger,
                    mutates_fields: spec.mutates_fields.clone(),
                    can_require_proposal: spec.can_require_proposal,
                })?,
                Ok(_) => self.update_hook(
                    id,
                    UpdateHookInput {
                        display_name: Some(spec.display_name.clone()),
                        description: Some(spec.description.clone()),
                        priority: Some(spec.priority),
                        enabled: Some(spec.enabled),
                        filter_cel: Some(spec.filter_cel.clone()),
                        transport: Some(transport),
                        worker_id: Some(worker_id),
                        http_url: Some(spec.http_url.clone()),
                        http_secret: spec.http_secret.clone().map(Some),
                        http_headers: Some(spec.http_headers.clone()),
                        ai_config: Some(spec.ai.clone()),
                        timeout_ms: spec.timeout_ms,
                        failure_policy: Some(spec.failure_policy),
                        max_attempts: Some(spec.max_attempts),
                        recheck_on_approval: Some(spec.recheck_on_approval),
                        token_mode: Some(spec.token_mode),
                        token_scopes: Some(spec.token_scopes.clone()),
                        allow_self_trigger: Some(spec.allow_self_trigger),
                        mutates_fields: Some(spec.mutates_fields.clone()),
                        can_require_proposal: Some(spec.can_require_proposal),
                    },
                )?,
                Err(e) => return Err(e),
            };
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: live_hook_hash(&final_hook),
                    orphaned: false,
                },
            );
        }

        // 6. Actions
        for (id, spec) in &manifest.actions {
            let key = format!("actions/{id}");
            let transport = if spec.worker.is_some() {
                TransportKind::Pull
            } else if spec.ai.is_some() {
                TransportKind::Ai
            } else {
                TransportKind::Http
            };
            let worker_id = spec
                .worker
                .as_deref()
                .map(|w| w.strip_prefix("workers/").unwrap_or(w).to_string());
            let final_action = match self.get_action(id) {
                Err(Error::NotFound(_)) => self.create_action(CreateActionInput {
                    id: Some(id.clone()),
                    name: spec.name.clone(),
                    scope: spec.scope,
                    collection: spec.collection.clone(),
                    display_name: spec.display_name.clone(),
                    description: spec.description.clone(),
                    enabled: spec.enabled,
                    execution_mode: spec.execution_mode,
                    input_schema: spec.input_schema.clone(),
                    output_schema: spec.output_schema.clone(),
                    transport,
                    worker_id,
                    http_url: spec.http_url.clone(),
                    http_secret: spec.http_secret.clone(),
                    http_headers: spec.http_headers.clone(),
                    ai_config: spec.ai.clone(),
                    timeout_ms: spec.timeout_ms,
                    max_attempts: spec.max_attempts,
                    allow_cel: spec.allow_cel.clone(),
                    require_proposal_cel: spec.require_proposal_cel.clone(),
                    expose_mcp: spec.expose_mcp,
                    token_mode: spec.token_mode,
                    token_scopes: spec.token_scopes.clone(),
                })?,
                Ok(_) => self.update_action(
                    id,
                    UpdateActionInput {
                        display_name: Some(spec.display_name.clone()),
                        description: Some(spec.description.clone()),
                        enabled: Some(spec.enabled),
                        execution_mode: Some(spec.execution_mode),
                        input_schema: spec.input_schema.clone(),
                        output_schema: spec.output_schema.clone(),
                        transport: Some(transport),
                        worker_id: Some(worker_id),
                        http_url: Some(spec.http_url.clone()),
                        http_secret: spec.http_secret.clone().map(Some),
                        http_headers: Some(spec.http_headers.clone()),
                        ai_config: Some(spec.ai.clone()),
                        timeout_ms: spec.timeout_ms,
                        max_attempts: Some(spec.max_attempts),
                        allow_cel: Some(spec.allow_cel.clone()),
                        require_proposal_cel: Some(spec.require_proposal_cel.clone()),
                        expose_mcp: Some(spec.expose_mcp),
                        token_mode: Some(spec.token_mode),
                        token_scopes: Some(spec.token_scopes.clone()),
                    },
                )?,
                Err(e) => return Err(e),
            };
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: live_action_hash(&final_action),
                    orphaned: false,
                },
            );
        }

        // 6b. MCP Prompts
        for (name, spec) in &manifest.mcp_prompts {
            let key = format!("mcp_prompts/{name}");
            let saved = self.upsert_mcp_prompt(
                name,
                &spec.description,
                &spec.arguments,
                &spec.template,
            )?;
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: mcp_prompt_hash(&McpPromptManifest {
                        description: saved.description,
                        arguments: saved.arguments,
                        template: saved.template,
                    }),
                    orphaned: false,
                },
            );
        }

        // 6c. Schedules
        for (id, spec) in &manifest.schedules {
            let key = format!("schedules/{id}");
            let target_kind = schedule_target_kind(spec);
            let action_id = spec
                .action
                .as_deref()
                .map(|a| a.strip_prefix("actions/").unwrap_or(a).to_string());
            let worker_id = spec
                .worker
                .as_deref()
                .map(|w| w.strip_prefix("workers/").unwrap_or(w).to_string());
            let final_sched = match self.get_schedule(id) {
                Err(Error::NotFound(_)) => self.create_schedule(CreateScheduleInput {
                    id: Some(id.clone()),
                    display_name: spec.display_name.clone(),
                    description: spec.description.clone(),
                    cron_expr: spec.cron_expr.clone(),
                    timezone: spec.timezone.clone(),
                    enabled: spec.enabled,
                    target_kind,
                    action_id,
                    worker_id,
                    http_url: spec.http_url.clone(),
                    http_secret: spec.http_secret.clone(),
                    http_headers: spec.http_headers.clone(),
                    ai_config: spec.ai.clone(),
                    input: spec.input.clone(),
                    timeout_ms: spec.timeout_ms,
                    max_attempts: spec.max_attempts,
                    token_mode: spec.token_mode,
                    token_scopes: spec.token_scopes.clone(),
                })?,
                Ok(_) => self.update_schedule(
                    id,
                    UpdateScheduleInput {
                        display_name: Some(spec.display_name.clone()),
                        description: Some(spec.description.clone()),
                        cron_expr: Some(spec.cron_expr.clone()),
                        timezone: Some(spec.timezone.clone()),
                        enabled: Some(spec.enabled),
                        target_kind: Some(target_kind),
                        action_id: Some(action_id),
                        worker_id: Some(worker_id),
                        http_url: Some(spec.http_url.clone()),
                        http_secret: spec.http_secret.clone().map(Some),
                        http_headers: Some(spec.http_headers.clone()),
                        ai_config: Some(spec.ai.clone()),
                        input: spec.input.clone(),
                        timeout_ms: spec.timeout_ms,
                        max_attempts: Some(spec.max_attempts),
                        token_mode: Some(spec.token_mode),
                        token_scopes: Some(spec.token_scopes.clone()),
                    },
                )?,
                Err(e) => return Err(e),
            };
            next_managed.insert(
                key,
                ManagedResourceEntry {
                    last_applied_hash: live_schedule_hash(&final_sched),
                    orphaned: false,
                },
            );
        }

        // 7. Seed records (create-if-absent, or overwrite if opts.reset_seed)
        //    Ordered by topological collection order so parent & referenced records exist first.
        let coll_rank: HashMap<&str, usize> = ordered_colls
            .iter()
            .enumerate()
            .map(|(idx, (name, _))| (name.as_str(), idx))
            .collect();
        let mut ordered_seed: Vec<(&String, &Vec<Value>)> = manifest.seed.iter().collect();
        ordered_seed.sort_by(|(a, _), (b, _)| {
            let ra = coll_rank.get(a.as_str()).copied().unwrap_or(usize::MAX);
            let rb = coll_rank.get(b.as_str()).copied().unwrap_or(usize::MAX);
            ra.cmp(&rb)
                .then_with(|| a.matches('/').count().cmp(&b.matches('/').count()))
                .then_with(|| a.cmp(b))
        });
        for (coll, rows) in ordered_seed {
            let seg = crate::paths::collection_segment(coll);
            for row in rows {
                let mut obj = row.as_object().expect("validated").clone();
                let rec_id = obj
                    .remove("id")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .expect("validated id");
                let parent = obj
                    .remove("parent")
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default();
                let owner = obj
                    .remove("owner")
                    .and_then(|v| v.as_str().map(str::to_string));
                let path = crate::paths::join_resource_path(&parent, seg, &rec_id);
                let exists = self.record_exists_by_path(&path)?;
                if !exists {
                    if let Some(o) = owner {
                        obj.insert("owner".into(), Value::String(o));
                    }
                    if parent.is_empty() {
                        self.create_as(coll, Some(&rec_id), Value::Object(obj), actor, None)?;
                    } else {
                        self.create_in_parent_as(
                            coll,
                            &parent,
                            Some(&rec_id),
                            Value::Object(obj),
                            actor,
                            None,
                        )?;
                    }
                } else if opts.reset_seed {
                    self.update_by_path(&path, Value::Object(obj), None, actor)?;
                }
            }
        }

        // 8. Prune or retain removed resources (schedules/prompts/hooks/actions first, then
        //    workers/apps/groups, then collections deepest-first).
        let removed: Vec<(String, ManagedResourceEntry)> = prev_managed
            .into_iter()
            .filter(|(k, _)| !next_managed.contains_key(k))
            .collect();

        if !opts.prune {
            for (k, mut entry) in removed {
                entry.orphaned = true;
                next_managed.insert(k, entry);
            }
        } else {
            let mut removed_schedules = Vec::new();
            let mut removed_prompts = Vec::new();
            let mut removed_hooks = Vec::new();
            let mut removed_actions = Vec::new();
            let mut removed_workers = Vec::new();
            let mut removed_apps = Vec::new();
            let mut removed_groups = Vec::new();
            let mut removed_colls = Vec::new();

            for (k, _) in removed {
                if let Some(id) = k.strip_prefix("schedules/") {
                    removed_schedules.push(id.to_string());
                } else if let Some(name) = k.strip_prefix("mcp_prompts/") {
                    removed_prompts.push(name.to_string());
                } else if let Some(id) = k.strip_prefix("hooks/") {
                    removed_hooks.push(id.to_string());
                } else if let Some(id) = k.strip_prefix("actions/") {
                    removed_actions.push(id.to_string());
                } else if let Some(id) = k.strip_prefix("workers/") {
                    removed_workers.push(id.to_string());
                } else if let Some(id) = k.strip_prefix("apps/") {
                    removed_apps.push(id.to_string());
                } else if let Some(id) = k.strip_prefix("groups/") {
                    removed_groups.push(id.to_string());
                } else if let Some(name) = k.strip_prefix("collections/") {
                    if name != "users" {
                        removed_colls.push(name.to_string());
                    }
                }
            }

            for id in removed_schedules {
                let _ = self.delete_schedule(&id);
            }
            for name in removed_prompts {
                let _ = self.delete_mcp_prompt(&name);
            }
            for id in removed_hooks {
                let _ = self.delete_hook(&id);
            }
            for id in removed_actions {
                let _ = self.delete_action(&id);
            }
            for id in removed_workers {
                let _ = self.delete_worker(&id);
            }
            for id in removed_apps {
                let _ = self.delete_app(&id);
            }
            for id in removed_groups {
                let _ = self.delete_group(&id);
            }
            // Deepest collections first.
            removed_colls.sort_by(|a, b| {
                b.matches('/')
                    .count()
                    .cmp(&a.matches('/').count())
                    .then_with(|| a.cmp(b))
            });
            for name in removed_colls {
                if self.collection(&name).is_ok() {
                    self.delete_collection_force(&name, opts.force_delete_data)?;
                }
            }
        }

        // 9. Persist blueprint record
        let now = timefmt::now();
        let install_time = existing_blueprint
            .as_ref()
            .map(|p| p.install_time.clone())
            .unwrap_or_else(|| now.clone());
        let site_mount = plan
            .effective_site_mount
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        let site_spa_fallback = manifest.site.as_ref().map(|s| s.spa_fallback).unwrap_or(true);
        let site_dir = opts
            .resolved_site_dir
            .clone()
            .or_else(|| existing_blueprint.as_ref().and_then(|p| p.site_dir.clone()));
        let managed_json = serde_json::to_string(&next_managed).unwrap_or_else(|_| "{}".into());
        let source = if opts.source.is_empty() {
            existing_blueprint
                .as_ref()
                .map(|p| p.source.clone())
                .unwrap_or_default()
        } else {
            opts.source.clone()
        };

        self.conn().execute(
            "INSERT INTO blueprints (
                id, display_name, version, description, source, manifest_sha256,
                managed_resources_json, site_dir, site_mount, site_spa_fallback,
                install_time, update_time
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (id) DO UPDATE SET
                display_name = excluded.display_name,
                version = excluded.version,
                description = excluded.description,
                source = excluded.source,
                manifest_sha256 = excluded.manifest_sha256,
                managed_resources_json = excluded.managed_resources_json,
                site_dir = excluded.site_dir,
                site_mount = excluded.site_mount,
                site_spa_fallback = excluded.site_spa_fallback,
                update_time = excluded.update_time",
            params![
                manifest.blueprint.id,
                plan.blueprint_name,
                manifest.blueprint.version,
                manifest.blueprint.description,
                source,
                plan.manifest_sha256,
                managed_json,
                site_dir,
                site_mount,
                i64::from(site_spa_fallback),
                install_time,
                now,
            ],
        )?;

        let blueprint = self.get_blueprint(&manifest.blueprint.id)?;
        Ok(ApplyBlueprintResult {
            blueprint,
            plan,
            minted_credentials,
        })
    }

    /// Detaches one resource from a blueprint's managed list so it remains in SQLite unmanaged.
    pub fn detach_blueprint_resource(&self, blueprint_id: &str, resource_key: &str) -> Result<BlueprintRecord> {
        let mut blueprint = self.get_blueprint(blueprint_id)?;
        if blueprint.managed_resources.remove(resource_key).is_none() {
            return Err(Error::NotFound(format!(
                "resource \"{resource_key}\" is not managed by blueprints/{}",
                blueprint.id
            )));
        }
        let managed_json =
            serde_json::to_string(&blueprint.managed_resources).unwrap_or_else(|_| "{}".into());
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE blueprints SET managed_resources_json = ?2, update_time = ?3 WHERE id = ?1",
            params![blueprint.id, managed_json, now],
        )?;
        self.get_blueprint(&blueprint.id)
    }

    /// Removes a blueprint record, optionally pruning its managed resources (non-destructive by default).
    pub fn delete_blueprint(
        &self,
        blueprint_id: &str,
        prune: bool,
        force_delete_data: bool,
    ) -> Result<DeleteBlueprintResult> {
        let blueprint = self.get_blueprint(blueprint_id)?;
        let mut pruned = Vec::new();
        let mut retained = Vec::new();

        if !prune {
            retained.extend(blueprint.managed_resources.keys().cloned());
        } else {
            // Re-use empty-manifest plan/apply prune validation!
            let empty = ManifestV1 {
                api_version: MANIFEST_API_VERSION.into(),
                blueprint: BlueprintMeta {
                    id: blueprint.id.clone(),
                    name: blueprint.display_name.clone(),
                    version: blueprint.version.clone(),
                    description: blueprint.description.clone(),
                    license: String::new(),
                },
                site: None,
                auth: None,
                collections: BTreeMap::new(),
                groups: BTreeMap::new(),
                workers: BTreeMap::new(),
                agents: BTreeMap::new(),
                hooks: BTreeMap::new(),
                actions: BTreeMap::new(),
                schedules: BTreeMap::new(),
                mcp_prompts: BTreeMap::new(),
                seed: BTreeMap::new(),
            };
            let opts = PlanOptions {
                prune: true,
                force_delete_data,
                ..PlanOptions::default()
            };
            let res = self.apply_blueprint(&empty, &opts, "system")?;
            for item in res.plan.items {
                if item.action == PlanAction::Prune {
                    pruned.push(item.resource);
                }
            }
        }

        self.conn()
            .execute("DELETE FROM blueprints WHERE id = ?1", params![blueprint.id])?;

        Ok(DeleteBlueprintResult {
            blueprint_id: blueprint.id,
            pruned,
            retained,
        })
    }

    /// Exports current database schemas, policies, groups, workers, agents, hooks, actions,
    /// schedules, and MCP prompts as a canonical [`ManifestV1`].
    pub fn export_manifest(
        &self,
        blueprint_id: Option<&str>,
        include_seed: bool,
    ) -> Result<ManifestV1> {
        let id = blueprint_id.unwrap_or("homestead-export").to_string();
        let display_name = self
            .setting("homestead_name")?
            .unwrap_or_else(|| "Homestead".into());

        let mut collections = BTreeMap::new();
        for c in self.collections()? {
            if c.name == "users" {
                continue;
            }
            collections.insert(
                c.name.clone(),
                CollectionManifest {
                    parent: c.parent,
                    type_name: c.type_name,
                    prefix: c.id_prefix,
                    description: c.description,
                    fields: c.fields,
                    policy: c.policy,
                },
            );
        }

        let mut groups = BTreeMap::new();
        for g in self.list_groups()? {
            let mut members = Vec::new();
            let mut raw_members = self.list_group_members(&g.id)?;
            raw_members.sort_by(|a, b| a.member.cmp(&b.member).then_with(|| a.role.cmp(&b.role)));
            for m in raw_members {
                if !m.member.starts_with("groups/") {
                    continue;
                }
                if m.role == "member" && m.expire_time.is_none() {
                    members.push(GroupMemberManifest::Path(m.member));
                } else {
                    members.push(GroupMemberManifest::Detailed(GroupMemberSpec {
                        member: m.member,
                        role: Some(m.role),
                        expire_time: m.expire_time,
                    }));
                }
            }
            groups.insert(
                g.id,
                GroupManifest {
                    display_name: g.display_name,
                    description: g.description,
                    members,
                },
            );
        }

        let mut workers = BTreeMap::new();
        for w in self.list_workers()? {
            workers.insert(
                w.id,
                WorkerManifest {
                    display_name: w.display_name,
                    description: w.description,
                },
            );
        }

        let mut agents = BTreeMap::new();
        for a in self.apps()? {
            let ai = self.app_ai_policy(&a.id)?;
            let ai_policy = if ai.local_only
                || ai.daily_call_limit.is_some()
                || ai.daily_token_limit.is_some()
            {
                Some(AgentAiPolicyManifest {
                    local_only: ai.local_only,
                    daily_call_limit: ai.daily_call_limit,
                    daily_token_limit: ai.daily_token_limit,
                })
            } else {
                None
            };
            let agent_groups = self.direct_groups_for_member(&format!("apps/{}", a.id))?;
            let write_limits = self.get_agent_write_limits(&a.id)?.map(|wl| {
                crate::guardrails::SetAgentWriteLimitsInput {
                    max_writes_per_hour: wl.max_writes_per_hour,
                    max_deletes_per_day: wl.max_deletes_per_day,
                    on_limit: Some(wl.on_limit),
                }
            });
            agents.insert(
                a.id,
                AgentManifest {
                    display_name: a.display_name,
                    kind: a.client_kind,
                    scopes: a.scopes,
                    groups: agent_groups,
                    cel_constraint: None,
                    ai_policy,
                    write_limits,
                },
            );
        }

        let mut hooks = BTreeMap::new();
        for h in self.list_hooks(None, None)? {
            hooks.insert(
                h.id,
                HookManifest {
                    display_name: h.display_name,
                    description: h.description,
                    collection: h.collection,
                    event: h.event,
                    priority: h.priority,
                    enabled: h.enabled,
                    filter_cel: h.filter_cel,
                    worker: h.worker_id,
                    http_url: h.http_url,
                    http_secret: None, // Never export plaintext secrets
                    http_headers: h.http_headers,
                    ai: h.ai_config,
                    timeout_ms: Some(h.timeout_ms),
                    failure_policy: h.failure_policy,
                    max_attempts: h.max_attempts,
                    recheck_on_approval: h.recheck_on_approval,
                    token_mode: h.token_mode,
                    token_scopes: h.token_scopes,
                    allow_self_trigger: h.allow_self_trigger,
                    mutates_fields: h.mutates_fields,
                    can_require_proposal: h.can_require_proposal,
                },
            );
        }

        let mut actions = BTreeMap::new();
        for a in self.list_actions(None)? {
            actions.insert(
                a.id,
                ActionManifest {
                    name: a.name,
                    scope: a.scope,
                    collection: a.collection,
                    display_name: a.display_name,
                    description: a.description,
                    enabled: a.enabled,
                    execution_mode: a.execution_mode,
                    input_schema: Some(a.input_schema),
                    output_schema: Some(a.output_schema),
                    worker: a.worker_id,
                    http_url: a.http_url,
                    http_secret: None,
                    http_headers: a.http_headers,
                    ai: a.ai_config,
                    timeout_ms: Some(a.timeout_ms),
                    max_attempts: a.max_attempts,
                    allow_cel: a.allow_cel,
                    require_proposal_cel: a.require_proposal_cel,
                    expose_mcp: a.expose_mcp,
                    token_mode: a.token_mode,
                    token_scopes: a.token_scopes,
                },
            );
        }

        let mut schedules = BTreeMap::new();
        for s in self.list_schedules()? {
            let input_opt = if s.input == json!({}) {
                None
            } else {
                Some(s.input)
            };
            schedules.insert(
                s.id,
                ScheduleManifest {
                    display_name: s.display_name,
                    description: s.description,
                    cron_expr: s.cron_expr,
                    timezone: s.timezone,
                    enabled: s.enabled,
                    action: s.action_id,
                    worker: s.worker_id,
                    http_url: s.http_url,
                    http_secret: None,
                    http_headers: s.http_headers,
                    ai: s.ai_config,
                    input: input_opt,
                    timeout_ms: Some(s.timeout_ms),
                    max_attempts: s.max_attempts,
                    token_mode: s.token_mode,
                    token_scopes: s.token_scopes,
                },
            );
        }

        let mut mcp_prompts = BTreeMap::new();
        for p in self.list_mcp_prompts()? {
            mcp_prompts.insert(
                p.name,
                McpPromptManifest {
                    description: p.description,
                    arguments: p.arguments,
                    template: p.template,
                },
            );
        }

        let mut seed = BTreeMap::new();
        if include_seed {
            for coll_name in collections.keys() {
                let list = self.list(
                    coll_name,
                    &crate::ListParams {
                        max_page_size: Some(1000),
                        ..Default::default()
                    },
                )?;
                if !list.results.is_empty() {
                    let rows: Vec<Value> = list
                        .results
                        .into_iter()
                        .map(|r| {
                            let mut map = r.data;
                            map.insert("id".into(), Value::String(r.id));
                            if !r.parent.is_empty() {
                                map.insert("parent".into(), Value::String(r.parent));
                            }
                            Value::Object(map)
                        })
                        .collect();
                    seed.insert(coll_name.clone(), rows);
                }
            }
        }

        let live_auth = self.auth_settings()?;
        let auth = if live_auth.signup_mode != crate::SignupMode::Open
            || live_auth.password_min_length != 8
            || live_auth.require_email_verification
            || !live_auth.allow_passkeys
        {
            Some(AuthManifest {
                signup_mode: Some(live_auth.signup_mode),
                password_min_length: Some(live_auth.password_min_length),
                require_email_verification: Some(live_auth.require_email_verification),
                allow_passkeys: Some(live_auth.allow_passkeys),
            })
        } else {
            None
        };

        Ok(ManifestV1 {
            api_version: MANIFEST_API_VERSION.into(),
            blueprint: BlueprintMeta {
                id,
                name: display_name,
                version: "0.1.0".into(),
                description: String::new(),
                license: String::new(),
            },
            site: None,
            auth,
            collections,
            groups,
            workers,
            agents,
            hooks,
            actions,
            schedules,
            mcp_prompts,
            seed,
        })
    }

    /// Lists direct group IDs (bare, sorted) that `member` belongs to.
    pub fn direct_groups_for_member(&self, member: &str) -> Result<Vec<String>> {
        let now = timefmt::now();
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT group_id FROM group_members
             WHERE member = ?1 AND (expire_time IS NULL OR expire_time > ?2)
             ORDER BY group_id ASC",
        )?;
        let rows = stmt.query_map(params![member, now], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Lists all stored declarative MCP prompts sorted by name.
    pub fn list_mcp_prompts(&self) -> Result<Vec<McpPrompt>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT name, description, arguments_json, template, create_time, update_time
             FROM mcp_prompts ORDER BY name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let args_raw: String = r.get(2)?;
            Ok(McpPrompt {
                path: format!("mcp-prompts/{name}"),
                name,
                description: r.get(1)?,
                arguments: serde_json::from_str(&args_raw).unwrap_or_default(),
                template: r.get(3)?,
                create_time: r.get(4)?,
                update_time: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    /// Fetches a single stored MCP prompt by name.
    pub fn get_mcp_prompt(&self, name: &str) -> Result<McpPrompt> {
        let clean = name.trim().strip_prefix("mcp-prompts/").unwrap_or(name.trim());
        self.conn()
            .query_row(
                "SELECT name, description, arguments_json, template, create_time, update_time
                 FROM mcp_prompts WHERE name = ?1",
                params![clean],
                |r| {
                    let n: String = r.get(0)?;
                    let args_raw: String = r.get(2)?;
                    Ok(McpPrompt {
                        path: format!("mcp-prompts/{n}"),
                        name: n,
                        description: r.get(1)?,
                        arguments: serde_json::from_str(&args_raw).unwrap_or_default(),
                        template: r.get(3)?,
                        create_time: r.get(4)?,
                        update_time: r.get(5)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("mcp-prompts/{clean} not found")))
    }

    /// Creates or updates a declarative MCP prompt.
    pub fn upsert_mcp_prompt(
        &self,
        name: &str,
        description: &str,
        arguments: &[McpPromptArg],
        template: &str,
    ) -> Result<McpPrompt> {
        let clean = name.trim();
        if !is_valid_prompt_name(clean) {
            return Err(Error::invalid(format!(
                "invalid MCP prompt name \"{clean}\" (must start with lowercase letter and contain only a-z, 0-9, _ or -)"
            )));
        }
        if template.trim().is_empty() {
            return Err(Error::invalid("MCP prompt template cannot be empty"));
        }
        for arg in arguments {
            if arg.name.trim().is_empty() {
                return Err(Error::invalid("MCP prompt argument name cannot be empty"));
            }
        }
        let now = timefmt::now();
        let args_json =
            serde_json::to_string(arguments).map_err(|e| Error::Internal(e.to_string()))?;
        self.conn().execute(
            "INSERT INTO mcp_prompts (name, description, arguments_json, template, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(name) DO UPDATE SET
               description = excluded.description,
               arguments_json = excluded.arguments_json,
               template = excluded.template,
               update_time = excluded.update_time",
            params![clean, description.trim(), args_json, template, now],
        )?;
        self.get_mcp_prompt(clean)
    }

    /// Deletes a stored MCP prompt by name.
    pub fn delete_mcp_prompt(&self, name: &str) -> Result<()> {
        let clean = name.trim().strip_prefix("mcp-prompts/").unwrap_or(name.trim());
        let deleted = self
            .conn()
            .execute("DELETE FROM mcp_prompts WHERE name = ?1", params![clean])?;
        if deleted == 0 {
            return Err(Error::NotFound(format!("mcp-prompts/{clean} not found")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_YAML: &str = r#"
api_version: homestead/v1
blueprint:
  id: receipt-vault
  name: Receipt Vault
  version: 0.1.0
  description: Local receipt tracker with AI approvals

collections:
  receipts:
    type_name: receipt
    prefix: rc
    fields:
      - name: merchant
        kind: string
        required: true
      - name: amount
        kind: number
        required: true
      - name: status
        kind: enum
        values: [inbox, categorized, approved]
      - name: internal_note
        kind: string
    policy:
      default_posture: owner_and_grants
      update:
        require_proposal: 'actor.is_agent && next.amount > 100'
      delete:
        require_proposal: 'actor.is_agent'
      fields:
        internal_note:
          read: '!actor.is_agent'
          write: '!actor.is_agent'

groups:
  reviewers:
    display_name: Reviewers

workers:
  payout-worker:
    display_name: Payout Worker

agents:
  receipt-agent:
    display_name: Receipt Agent
    scopes:
      - receipts:write
      - blobs:read
    ai_policy:
      local_only: true
      daily_call_limit: 50

hooks:
  receipt-recheck:
    collection: receipts
    event: before_update
    worker: payout-worker
    recheck_on_approval: true

actions:
  receipts-export:
    name: export-csv
    scope: collection
    collection: receipts
    worker: payout-worker
    mode: async
    expose_mcp: true

seed:
  receipts:
    - id: rc-coffee
      merchant: Blue Bottle
      amount: 6.5
      status: inbox
"#;

    #[test]
    fn env_expansion_supports_defaults_and_rejects_missing() {
        let out = expand_env_vars("url: ${HOOK_URL:-https://example.com}/${TOKEN}", |k| match k {
            "TOKEN" => Some("abc".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(out, "url: https://example.com/abc");

        let err = expand_env_vars("secret: ${MISSING_VAR}", |_| None).unwrap_err();
        assert!(err.to_string().contains("MISSING_VAR"));
    }

    #[test]
    fn apply_is_idempotent_and_protects_drift_and_breaking_changes() {
        let store = Store::open_in_memory().unwrap();
        let manifest = parse_manifest(SAMPLE_YAML).unwrap();

        // 1. First apply creates everything and mints worker + agent tokens.
        let res = store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();
        assert_eq!(res.blueprint.id, "receipt-vault");
        assert_eq!(res.minted_credentials.len(), 2);
        assert!(store.collection("receipts").is_ok());
        assert!(store.get_by_path("receipts/rc-coffee").is_ok());

        // 2. Re-apply is a no-op with zero minted tokens and never overwrites seed edits.
        store
            .update_by_path(
                "receipts/rc-coffee",
                json!({"merchant": "Edited Locally"}),
                None,
                "superusers/admin",
            )
            .unwrap();
        let res2 = store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();
        assert!(res2.minted_credentials.is_empty());
        let coffee = store.get_by_path("receipts/rc-coffee").unwrap();
        assert_eq!(coffee.data["merchant"], "Edited Locally");

        // 3. Manual Console drift triggers 409 Conflict unless --force-conflicts is set.
        let mut live = store.collection("receipts").unwrap();
        live.description = "Edited in Console".into();
        store.update_collection(&live, "superusers/admin").unwrap();

        let drift_plan = store.plan_blueprint(&manifest, &PlanOptions::default()).unwrap();
        assert!(drift_plan
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::ManualDrift));
        let err = store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap_err();
        assert!(matches!(err, Error::Problem { status: 409, .. }));

        // Force-conflicts resolves drift cleanly.
        let forced = store
            .apply_blueprint(
                &manifest,
                &PlanOptions {
                    force_conflicts: true,
                    ..PlanOptions::default()
                },
                "superusers/admin",
            )
            .unwrap();
        assert_eq!(forced.plan.conflicts.len(), 0);

        // 4. Breaking schema change on non-empty collection is blocked unless --allow-breaking.
        let mut broken = manifest.clone();
        broken
            .collections
            .get_mut("receipts")
            .unwrap()
            .fields
            .retain(|f| f.name != "merchant");
        let plan_break = store.plan_blueprint(&broken, &PlanOptions::default()).unwrap();
        assert!(plan_break
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::BreakingSchemaChange));

        // 5. Security downgrade (removing !actor.is_agent redaction) is flagged & blocked.
        let mut insecure = manifest.clone();
        insecure
            .collections
            .get_mut("receipts")
            .unwrap()
            .policy
            .as_mut()
            .unwrap()
            .fields
            .clear();
        let plan_sec = store.plan_blueprint(&insecure, &PlanOptions::default()).unwrap();
        assert!(plan_sec
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::SecurityDowngrade));
    }

    #[test]
    fn removing_collection_retains_by_default_and_prunes_safely() {
        let store = Store::open_in_memory().unwrap();
        let mut manifest = parse_manifest(SAMPLE_YAML).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();

        // Remove receipts + its hook/action/seed from manifest.
        manifest.collections.remove("receipts");
        manifest.hooks.remove("receipt-recheck");
        manifest.actions.remove("receipts-export");
        manifest.seed.remove("receipts");

        // Default apply retains receipts and marks it orphaned.
        let retained = store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();
        assert!(store.collection("receipts").is_ok());
        assert!(retained.blueprint.managed_resources["collections/receipts"].orphaned);

        // --prune refuses while receipts has 1 live record.
        let prune_plan = store
            .plan_blueprint(
                &manifest,
                &PlanOptions {
                    prune: true,
                    ..PlanOptions::default()
                },
            )
            .unwrap();
        assert!(prune_plan
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::PruneBlocked));

        // --prune --force-delete-data deletes the collection cleanly.
        let pruned = store
            .apply_blueprint(
                &manifest,
                &PlanOptions {
                    prune: true,
                    force_delete_data: true,
                    ..PlanOptions::default()
                },
                "superusers/admin",
            )
            .unwrap();
        assert!(store.collection("receipts").is_err());
        assert!(!pruned.blueprint.managed_resources.contains_key("collections/receipts"));
    }

    #[test]
    fn ownership_collision_blocks_other_blueprint_and_unmanaged_until_adopt() {
        let store = Store::open_in_memory().unwrap();
        let manifest = parse_manifest(SAMPLE_YAML).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();

        // Another blueprint trying to declare `receipts` fails even with --adopt.
        let mut other = manifest.clone();
        other.blueprint.id = "other-blueprint".into();
        let plan = store
            .plan_blueprint(
                &other,
                &PlanOptions {
                    adopt: true,
                    ..PlanOptions::default()
                },
            )
            .unwrap();
        assert!(plan
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::OwnershipCollision && c.resource == "collections/receipts"));
    }

    #[test]
    fn export_round_trips_through_yaml() {
        let store = Store::open_in_memory().unwrap();
        let manifest = parse_manifest(SAMPLE_YAML).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();

        let exported = store.export_manifest(Some("exported-blueprint"), true).unwrap();
        let yaml = serialize_manifest_yaml(&exported).unwrap();
        let reparsed = parse_manifest(&yaml).unwrap();
        assert_eq!(reparsed.blueprint.id, "exported-blueprint");
        assert!(reparsed.collections.contains_key("receipts"));
        assert!(reparsed.groups.contains_key("reviewers"));
        assert!(reparsed.workers.contains_key("payout-worker"));
        assert!(reparsed.agents.contains_key("receipt-agent"));
        assert!(reparsed.hooks.contains_key("receipt-recheck"));
        assert!(reparsed.actions.contains_key("receipts-export"));
        assert_eq!(reparsed.seed["receipts"].len(), 1);
    }

    #[test]
    fn reference_dependencies_apply_and_seed_topologically() {
        let store = Store::open_in_memory().unwrap();
        // `churches/event_signups` sorts alphabetically BEFORE `churches/events` ('_' < 's'),
        // yet references `churches/events`. Both collection creation and seeding must succeed.
        let yaml = r#"
api_version: homestead/v1
blueprint:
  id: topo-refs
collections:
  churches:
    prefix: ch
    fields:
      - { name: name, kind: string, required: true }
  churches/event_signups:
    parent: churches
    prefix: es
    fields:
      - { name: event, kind: reference, collection: churches/events, required: true }
      - { name: signer_name, kind: string, required: true }
  churches/events:
    parent: churches
    prefix: ev
    fields:
      - { name: title, kind: string, required: true }
seed:
  churches:
    - { id: grace, name: Grace Community }
  churches/event_signups:
    - { id: su-1, parent: churches/grace, event: churches/grace/events/potluck, signer_name: Hannah }
  churches/events:
    - { id: potluck, parent: churches/grace, title: Winter Chili Potluck }
"#;
        let manifest = parse_manifest(yaml).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();
        assert!(store.collection("churches/events").is_ok());
        assert!(store.collection("churches/event_signups").is_ok());
        let signup = store
            .get_by_path("churches/grace/event_signups/su-1")
            .unwrap();
        assert_eq!(signup.data["event"], "churches/grace/events/potluck");
    }

    #[test]
    fn groups_members_and_auth_block_apply_idempotently_and_export() {
        let store = Store::open_in_memory().unwrap();
        let yaml = r#"
api_version: homestead/v1
blueprint:
  id: church-rbac
auth:
  signup_mode: invite_only
  password_min_length: 10
  allow_passkeys: false
groups:
  cap-directory-read:
    display_name: Directory Read
    members:
      - groups/role-member
      - groups/role-admin
  role-member:
    display_name: Member
    members:
      - { member: groups/role-admin, role: manager }
  role-admin:
    display_name: Admin
"#;
        let manifest = parse_manifest(yaml).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();

        let auth = store.auth_settings().unwrap();
        assert_eq!(auth.signup_mode, crate::SignupMode::InviteOnly);
        assert_eq!(auth.password_min_length, 10);
        assert!(!auth.allow_passkeys);

        // Nested group hierarchy & manager role wired cleanly.
        assert!(store
            .resolve_groups("groups/role-admin")
            .unwrap()
            .contains(&"groups/cap-directory-read".to_string()));
        assert!(store
            .is_group_manager("groups/role-admin", "groups/role-member")
            .unwrap());

        // Adding a runtime human user to role-member must NOT cause manual drift on re-apply.
        store
            .add_group_member(
                "role-member",
                crate::AddGroupMemberInput {
                    member: "users/hannah".into(),
                    role: Some("member".into()),
                    expire_time: None,
                },
            )
            .unwrap();
        let plan = store
            .plan_blueprint(&manifest, &PlanOptions::default())
            .unwrap();
        assert!(plan.conflicts.is_empty());
        assert!(plan.items.iter().all(|i| i.action == PlanAction::Unchanged));

        // Widening signup_mode from invite_only -> open triggers SecurityDowngrade unless allowed.
        let mut widened = manifest.clone();
        widened.auth.as_mut().unwrap().signup_mode = Some(crate::SignupMode::Open);
        let warn_plan = store
            .plan_blueprint(&widened, &PlanOptions::default())
            .unwrap();
        assert!(warn_plan
            .conflicts
            .iter()
            .any(|c| c.kind == ConflictKind::SecurityDowngrade && c.resource == "auth/settings"));

        // Export round-trips auth settings and nested group memberships (excluding runtime users/*).
        let exported = store.export_manifest(Some("church-rbac"), false).unwrap();
        let out_yaml = serialize_manifest_yaml(&exported).unwrap();
        let reparsed = parse_manifest(&out_yaml).unwrap();
        let reparsed_auth = reparsed.auth.expect("auth exported");
        assert_eq!(reparsed_auth.signup_mode, Some(crate::SignupMode::InviteOnly));
        assert_eq!(reparsed_auth.password_min_length, Some(10));
        assert_eq!(reparsed_auth.allow_passkeys, Some(false));
        assert_eq!(
            reparsed.groups["cap-directory-read"].members,
            vec![
                GroupMemberManifest::Path("groups/role-admin".into()),
                GroupMemberManifest::Path("groups/role-member".into()),
            ]
        );
        assert_eq!(
            reparsed.groups["role-member"].members,
            vec![GroupMemberManifest::Detailed(GroupMemberSpec {
                member: "groups/role-admin".into(),
                role: Some("manager".into()),
                expire_time: None,
            })]
        );
    }

    #[test]
    fn constraint_tightening_reports_constraint_change_not_type_change() {
        let store = Store::open_in_memory().unwrap();
        let manifest = parse_manifest(SAMPLE_YAML).unwrap();
        store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();

        let mut tightened = manifest.clone();
        let merchant = tightened
            .collections
            .get_mut("receipts")
            .unwrap()
            .fields
            .iter_mut()
            .find(|f| f.name == "merchant")
            .unwrap();
        merchant.kind = Kind::String {
            min_length: Some(3),
            max_length: None,
            pattern: None,
        };

        let plan = store
            .plan_blueprint(&tightened, &PlanOptions::default())
            .unwrap();
        let conflict = plan
            .conflicts
            .iter()
            .find(|c| c.kind == ConflictKind::BreakingSchemaChange)
            .expect("expected breaking schema conflict");
        assert!(
            conflict
                .message
                .contains("changes string constraints on field \"merchant\""),
            "unexpected message: {}",
            conflict.message
        );
    }

    #[test]
    fn blueprint_supports_auth_lifecycle_hooks_and_blocks_ai_transport() {
        let yaml = r#"
api_version: homestead/v1
blueprint:
  id: auth-mailer
  name: Auth Mailer
  version: 0.1.0
workers:
  mailer:
    display_name: Outbound Mailer
hooks:
  send-invite:
    collection: auth
    event: auth_invite_created
    worker: mailer
    token_mode: none
  send-reset:
    collection: auth
    event: auth_password_reset_requested
    worker: mailer
    token_mode: none
"#;
        let store = Store::open_in_memory().unwrap();
        let manifest = parse_manifest(yaml).unwrap();
        let applied = store
            .apply_blueprint(&manifest, &PlanOptions::default(), "superusers/admin")
            .unwrap();
        assert_eq!(applied.blueprint.id, "auth-mailer");
        let h = store.get_hook("send-invite").unwrap();
        assert_eq!(h.collection, "auth");
        assert_eq!(h.event, HookEvent::AuthInviteCreated);
        assert!(store
            .has_enabled_auth_hook(HookEvent::AuthPasswordResetRequested)
            .unwrap());

        // Rejects ai transport on auth_* hooks.
        let bad_ai_yaml = r#"
api_version: homestead/v1
blueprint:
  id: bad-auth-ai
  name: Bad Auth AI
  version: 0.1.0
hooks:
  send-invite:
    collection: auth
    event: auth_invite_created
    ai:
      prompt: "Draft an invite email"
"#;
        let err = parse_manifest(bad_ai_yaml).unwrap_err();
        assert!(
            err.to_string().contains("cannot use `ai` transport"),
            "unexpected error: {err}"
        );

        // Rejects auth_* hooks targeting a non-auth collection.
        let bad_coll_yaml = r#"
api_version: homestead/v1
blueprint:
  id: bad-auth-coll
  name: Bad Auth Coll
  version: 0.1.0
workers:
  mailer:
    display_name: Mailer
hooks:
  send-invite:
    collection: users
    event: auth_invite_created
    worker: mailer
"#;
        let err = parse_manifest(bad_coll_yaml).unwrap_err();
        assert!(
            err.to_string().contains("must target collection \"auth\""),
            "unexpected error: {err}"
        );
    }
}

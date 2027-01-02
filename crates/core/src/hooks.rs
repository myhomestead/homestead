//! Language-agnostic lifecycle hooks (`before_*` / `after_*`), typed Custom Actions,
//! Pull Workers, and transactional outbox / invocation queue for Homestead.
//!
//! See `docs/hooks-and-actions.md` for the complete specification.

use std::collections::BTreeMap;

use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Timelike, Utc};
use crate::db::{
    params, params_from_iter, DbConn as Connection, OptionalExt as OptionalExtension, SqlRow,
    SqlValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::access::RecordVerb;
use crate::auth::{hash_secret, issue_hook_invocation_token_conn, issue_with_constraints, Principal};
use crate::operations::{complete_operation_on_tx, insert_operation_on_tx, Operation};
use crate::policy::{eval_policy_condition, validate_policy_expr, ActorContext, PolicyEvalContext};
use crate::proposals::Proposal;
use crate::store::{Resource, Store};
use crate::{ids, timefmt, Error, Result};

/// Default recursion cap across chained hook-initiated writes.
pub const DEFAULT_MAX_TRIGGER_DEPTH: u8 = 5;
/// Hard ceiling for configurable recursion depth.
pub const HARD_MAX_TRIGGER_DEPTH: u8 = 16;
/// Number of seconds since `last_heartbeat_time` that a pull worker is considered online.
pub const WORKER_ONLINE_WINDOW_SECS: i64 = 30;
/// Default sync `before_*` hook timeout (ms).
pub const DEFAULT_BEFORE_TIMEOUT_MS: i64 = 5_000;
/// Max sync `before_*` hook timeout (ms).
pub const MAX_BEFORE_TIMEOUT_MS: i64 = 30_000;
/// Default async `after_*` hook timeout (ms).
pub const DEFAULT_AFTER_TIMEOUT_MS: i64 = 30_000;
/// Default Custom Action timeout (ms).
pub const DEFAULT_ACTION_TIMEOUT_MS: i64 = 15_000;
/// Max async / action timeout (ms).
pub const MAX_ASYNC_TIMEOUT_MS: i64 = 300_000;

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS workers (
    id                  TEXT PRIMARY KEY,
    display_name        TEXT NOT NULL DEFAULT '',
    description         TEXT NOT NULL DEFAULT '',
    disabled            INTEGER NOT NULL DEFAULT 0,
    last_heartbeat_time TEXT,
    metadata_json       TEXT NOT NULL DEFAULT '{}',
    create_time         TEXT NOT NULL,
    update_time         TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS hooks (
    id                   TEXT PRIMARY KEY,
    display_name         TEXT NOT NULL DEFAULT '',
    description          TEXT NOT NULL DEFAULT '',
    collection           TEXT NOT NULL,
    event                TEXT NOT NULL,
    priority             INTEGER NOT NULL DEFAULT 100,
    enabled              INTEGER NOT NULL DEFAULT 1,
    filter_cel           TEXT,
    transport            TEXT NOT NULL,
    worker_id            TEXT,
    http_url             TEXT,
    http_headers_json    TEXT NOT NULL DEFAULT '{}',
    ai_config_json       TEXT,
    timeout_ms           INTEGER NOT NULL DEFAULT 5000,
    failure_policy       TEXT NOT NULL DEFAULT 'fail_closed',
    max_attempts         INTEGER NOT NULL DEFAULT 5,
    recheck_on_approval  INTEGER NOT NULL DEFAULT 0,
    token_mode           TEXT NOT NULL DEFAULT 'none',
    token_scopes_json    TEXT NOT NULL DEFAULT '[]',
    allow_self_trigger   INTEGER NOT NULL DEFAULT 0,
    mutates_fields_json  TEXT NOT NULL DEFAULT '[]',
    can_require_proposal INTEGER NOT NULL DEFAULT 0,
    create_time          TEXT NOT NULL,
    update_time          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hooks_by_collection_event
    ON hooks (collection, event, enabled, priority, id);
CREATE INDEX IF NOT EXISTS hooks_by_worker
    ON hooks (worker_id);

CREATE TABLE IF NOT EXISTS hook_secrets (
    target_kind    TEXT NOT NULL,
    target_id      TEXT NOT NULL,
    signing_secret TEXT NOT NULL,
    update_time    TEXT NOT NULL,
    PRIMARY KEY (target_kind, target_id)
);

CREATE TABLE IF NOT EXISTS actions (
    id                   TEXT PRIMARY KEY,
    name                 TEXT NOT NULL,
    scope                TEXT NOT NULL,
    collection           TEXT,
    display_name         TEXT NOT NULL DEFAULT '',
    description          TEXT NOT NULL DEFAULT '',
    enabled              INTEGER NOT NULL DEFAULT 1,
    execution_mode       TEXT NOT NULL DEFAULT 'sync',
    input_schema_json    TEXT NOT NULL DEFAULT '{"type":"object","properties":{}}',
    output_schema_json   TEXT NOT NULL DEFAULT '{"type":"object"}',
    transport            TEXT NOT NULL,
    worker_id            TEXT,
    http_url             TEXT,
    http_headers_json    TEXT NOT NULL DEFAULT '{}',
    ai_config_json       TEXT,
    timeout_ms           INTEGER NOT NULL DEFAULT 15000,
    max_attempts         INTEGER NOT NULL DEFAULT 3,
    allow_cel            TEXT NOT NULL DEFAULT 'false',
    require_proposal_cel TEXT,
    expose_mcp           INTEGER NOT NULL DEFAULT 1,
    token_mode           TEXT NOT NULL DEFAULT 'delegated_actor',
    token_scopes_json    TEXT NOT NULL DEFAULT '[]',
    create_time          TEXT NOT NULL,
    update_time          TEXT NOT NULL,
    UNIQUE(scope, collection, name)
);
CREATE INDEX IF NOT EXISTS actions_by_collection ON actions (collection, enabled);
CREATE INDEX IF NOT EXISTS actions_by_worker ON actions (worker_id);

CREATE TABLE IF NOT EXISTS schedules (
    id                TEXT PRIMARY KEY,
    display_name      TEXT NOT NULL DEFAULT '',
    description       TEXT NOT NULL DEFAULT '',
    cron_expr         TEXT NOT NULL,
    timezone          TEXT NOT NULL DEFAULT 'UTC',
    enabled           INTEGER NOT NULL DEFAULT 1,
    target_kind       TEXT NOT NULL,
    action_id         TEXT,
    worker_id         TEXT,
    http_url          TEXT,
    http_headers_json TEXT NOT NULL DEFAULT '{}',
    ai_config_json    TEXT,
    input_json        TEXT NOT NULL DEFAULT '{}',
    timeout_ms        INTEGER NOT NULL DEFAULT 30000,
    max_attempts      INTEGER NOT NULL DEFAULT 3,
    token_mode        TEXT NOT NULL DEFAULT 'scoped',
    token_scopes_json TEXT NOT NULL DEFAULT '[]',
    last_run_time     TEXT,
    next_run_time     TEXT,
    create_time       TEXT NOT NULL,
    update_time       TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS schedules_due
    ON schedules (enabled, next_run_time)
    WHERE enabled = 1;

CREATE TABLE IF NOT EXISTS invocations (
    id                TEXT PRIMARY KEY,
    kind              TEXT NOT NULL,
    mode              TEXT NOT NULL,
    target_kind       TEXT NOT NULL,
    target_id         TEXT NOT NULL,
    transport         TEXT NOT NULL,
    worker_id         TEXT,
    operation_id      TEXT,
    status            TEXT NOT NULL,
    attempt           INTEGER NOT NULL DEFAULT 0,
    max_attempts      INTEGER NOT NULL DEFAULT 1,
    next_attempt_time TEXT NOT NULL,
    lease_token       TEXT,
    lease_expire_time TEXT,
    collection        TEXT,
    record_id         TEXT,
    actor_path        TEXT NOT NULL,
    trigger_depth     INTEGER NOT NULL DEFAULT 0,
    origin_hook       TEXT,
    payload_json      TEXT NOT NULL,
    result_json       TEXT,
    error_json        TEXT,
    duration_ms       INTEGER,
    create_time       TEXT NOT NULL,
    update_time       TEXT NOT NULL,
    complete_time     TEXT
);
CREATE INDEX IF NOT EXISTS invocations_pull_queue
    ON invocations (worker_id, status, next_attempt_time, create_time)
    WHERE transport = 'pull' AND status IN ('pending', 'leased');
CREATE INDEX IF NOT EXISTS invocations_http_queue
    ON invocations (status, next_attempt_time, create_time)
    WHERE transport = 'http' AND mode = 'async' AND status IN ('pending', 'leased');
CREATE INDEX IF NOT EXISTS invocations_ai_queue
    ON invocations (status, next_attempt_time, create_time)
    WHERE transport = 'ai' AND mode = 'async' AND status IN ('pending', 'leased');
CREATE INDEX IF NOT EXISTS invocations_by_target
    ON invocations (target_kind, target_id, create_time DESC);
CREATE INDEX IF NOT EXISTS invocations_terminal_retention
    ON invocations (complete_time, update_time)
    WHERE status IN ('succeeded', 'failed', 'dead_letter', 'timed_out');
"#;

/// Default retention window for completed hook/action/schedule invocations (14 days).
pub const DEFAULT_INVOCATION_RETENTION_SECS: i64 = 14 * 24 * 60 * 60;
/// Maximum terminal invocation rows deleted per retention batch to keep SQLite write locks short.
pub const DEFAULT_INVOCATION_PRUNE_BATCH: usize = 1000;

/// Recursion metadata attached to `hook_invocation` tokens (`hbi_`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookTokenMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_hook: Option<String>,
    #[serde(default)]
    pub trigger_depth: u8,
}

/// Lifecycle hook event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    BeforeCreate,
    BeforeUpdate,
    BeforeDelete,
    AfterCreate,
    AfterUpdate,
    AfterDelete,
    AfterProposalCreate,
    AfterProposalDecide,
    AuthInviteCreated,
    AuthPasswordResetRequested,
    AuthEmailVerificationRequested,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeCreate => "before_create",
            Self::BeforeUpdate => "before_update",
            Self::BeforeDelete => "before_delete",
            Self::AfterCreate => "after_create",
            Self::AfterUpdate => "after_update",
            Self::AfterDelete => "after_delete",
            Self::AfterProposalCreate => "after_proposal_create",
            Self::AfterProposalDecide => "after_proposal_decide",
            Self::AuthInviteCreated => "auth_invite_created",
            Self::AuthPasswordResetRequested => "auth_password_reset_requested",
            Self::AuthEmailVerificationRequested => "auth_email_verification_requested",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "before_create" => Ok(Self::BeforeCreate),
            "before_update" => Ok(Self::BeforeUpdate),
            "before_delete" => Ok(Self::BeforeDelete),
            "after_create" => Ok(Self::AfterCreate),
            "after_update" => Ok(Self::AfterUpdate),
            "after_delete" => Ok(Self::AfterDelete),
            "after_proposal_create" => Ok(Self::AfterProposalCreate),
            "after_proposal_decide" => Ok(Self::AfterProposalDecide),
            "auth_invite_created" => Ok(Self::AuthInviteCreated),
            "auth_password_reset_requested" => Ok(Self::AuthPasswordResetRequested),
            "auth_email_verification_requested" => Ok(Self::AuthEmailVerificationRequested),
            other => Err(Error::invalid(format!(
                "invalid hook event \"{other}\": expected before_create, before_update, before_delete, after_create, after_update, after_delete, after_proposal_create, after_proposal_decide, auth_invite_created, auth_password_reset_requested, or auth_email_verification_requested"
            ))),
        }
    }

    pub fn is_before(self) -> bool {
        matches!(
            self,
            Self::BeforeCreate | Self::BeforeUpdate | Self::BeforeDelete
        )
    }

    pub fn is_after(self) -> bool {
        !self.is_before()
    }

    pub fn is_proposal_event(self) -> bool {
        matches!(self, Self::AfterProposalCreate | Self::AfterProposalDecide)
    }

    pub fn is_auth_event(self) -> bool {
        matches!(
            self,
            Self::AuthInviteCreated
                | Self::AuthPasswordResetRequested
                | Self::AuthEmailVerificationRequested
        )
    }

    pub fn record_verb(self) -> RecordVerb {
        match self {
            Self::BeforeCreate
            | Self::AfterCreate
            | Self::AfterProposalCreate
            | Self::AuthInviteCreated
            | Self::AuthPasswordResetRequested
            | Self::AuthEmailVerificationRequested => RecordVerb::Create,
            Self::BeforeUpdate | Self::AfterUpdate | Self::AfterProposalDecide => {
                RecordVerb::Update
            }
            Self::BeforeDelete | Self::AfterDelete => RecordVerb::Delete,
        }
    }
}

/// Execution transport for hooks and actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Pull,
    Http,
    Ai,
}

impl TransportKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Http => "http",
            Self::Ai => "ai",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pull" => Ok(Self::Pull),
            "http" => Ok(Self::Http),
            "ai" => Ok(Self::Ai),
            other => Err(Error::invalid(format!(
                "invalid transport \"{other}\": expected \"pull\", \"http\", or \"ai\""
            ))),
        }
    }
}

/// Output behavior for a declarative `transport: "ai"` hook, action, or schedule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiHandlerMode {
    /// Return the raw/structured AI output directly (or pass through a decision object on `before_*`).
    #[default]
    Output,
    /// On `before_*` hooks, merge the structured AI JSON output into the pending record mutation.
    Mutate,
    /// On `before_*` hooks, escalate to a Proposal (with optional patch). On `after_*` hooks and
    /// schedules, stage a `record_create` Proposal in `target_collection` from the structured JSON output.
    Propose,
    /// On `after_*` hooks and schedules, create a record directly in `target_collection` from the JSON output.
    RecordCreate,
}

/// Declarative zero-worker AI handler configuration for `transport: "ai"`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AiHandlerConfig {
    /// Prompt template supporting `{{path.to.field}}` substitution against the invocation payload.
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// `"fast" | "smart" | "vision"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    /// Optional JSON Schema enforcing structured JSON output from the brokered AI service.
    #[serde(default, alias = "schema", skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    #[serde(default)]
    pub mode: AiHandlerMode,
    /// Target collection for `mode: "propose"` or `mode: "record_create"` on async hooks/schedules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_collection: Option<String>,
    /// Record/input field names containing `blobs/{id}` references to attach for vision/PDF models.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blob_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

/// Target kind for a cron schedule (`schedules/{id}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleTargetKind {
    Action,
    Worker,
    Http,
    Ai,
}

impl ScheduleTargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::Worker => "worker",
            Self::Http => "http",
            Self::Ai => "ai",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "action" => Ok(Self::Action),
            "worker" => Ok(Self::Worker),
            "http" => Ok(Self::Http),
            "ai" => Ok(Self::Ai),
            other => Err(Error::invalid(format!(
                "invalid schedule target_kind \"{other}\": expected \"action\", \"worker\", \"http\", or \"ai\""
            ))),
        }
    }
}

/// Durable cron schedule resource (`schedules/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schedule {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub cron_expr: String,
    pub timezone: String,
    pub enabled: bool,
    pub target_kind: ScheduleTargetKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    pub has_http_secret: bool,
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_config: Option<AiHandlerConfig>,
    pub input: Value,
    pub timeout_ms: i64,
    pub max_attempts: i64,
    pub token_mode: TokenMode,
    pub token_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run_time: Option<String>,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateScheduleInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(alias = "cron")]
    pub cron_expr: String,
    #[serde(default = "default_utc_tz")]
    pub timezone: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub target_kind: ScheduleTargetKind,
    #[serde(default)]
    pub action_id: Option<String>,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub http_url: Option<String>,
    #[serde(default)]
    pub http_secret: Option<String>,
    #[serde(default)]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<AiHandlerConfig>,
    #[serde(default)]
    pub input: Option<Value>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default = "default_action_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_schedule_token_mode")]
    pub token_mode: TokenMode,
    #[serde(default)]
    pub token_scopes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateScheduleInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, alias = "cron")]
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub target_kind: Option<ScheduleTargetKind>,
    #[serde(default)]
    pub action_id: Option<Option<String>>,
    #[serde(default)]
    pub worker_id: Option<Option<String>>,
    #[serde(default)]
    pub http_url: Option<Option<String>>,
    #[serde(default)]
    pub http_secret: Option<Option<String>>,
    #[serde(default)]
    pub http_headers: Option<BTreeMap<String, String>>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<Option<AiHandlerConfig>>,
    #[serde(default)]
    pub input: Option<Value>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub max_attempts: Option<i64>,
    #[serde(default)]
    pub token_mode: Option<TokenMode>,
    #[serde(default)]
    pub token_scopes: Option<Vec<String>>,
}

fn default_utc_tz() -> String {
    "UTC".to_string()
}

fn default_schedule_token_mode() -> TokenMode {
    TokenMode::Scoped
}

// ── Lightweight 5-field Cron Parser ─────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CronSpec {
    minutes: [bool; 60],
    hours: [bool; 24],
    dom: [bool; 32],
    months: [bool; 13],
    dow: [bool; 7],
    dom_wildcard: bool,
    dow_wildcard: bool,
}

fn parse_cron_field(raw: &str, min: u32, max: u32, allow_seven_as_zero: bool) -> Result<(Vec<u32>, bool)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid("empty cron field"));
    }
    let wildcard = trimmed == "*";
    let mut vals = Vec::new();
    for part in trimmed.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(Error::invalid(format!("invalid cron list \"{raw}\"")));
        }
        let (range_part, step) = if let Some((l, r)) = part.split_once('/') {
            let st: u32 = r
                .trim()
                .parse()
                .map_err(|_| Error::invalid(format!("invalid cron step \"{part}\"")))?;
            if st == 0 {
                return Err(Error::invalid("cron step must be >= 1"));
            }
            (l.trim(), st)
        } else {
            (part, 1)
        };
        let (start, end) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let s: u32 = a
                .trim()
                .parse()
                .map_err(|_| Error::invalid(format!("invalid cron range start \"{part}\"")))?;
            let e: u32 = b
                .trim()
                .parse()
                .map_err(|_| Error::invalid(format!("invalid cron range end \"{part}\"")))?;
            if s > e {
                return Err(Error::invalid(format!("cron range start > end in \"{part}\"")));
            }
            (s, e)
        } else {
            let v: u32 = range_part
                .parse()
                .map_err(|_| Error::invalid(format!("invalid cron value \"{part}\"")))?;
            if part.contains('/') {
                (v, max)
            } else {
                (v, v)
            }
        };
        let upper_bound = if allow_seven_as_zero { 7 } else { max };
        if start < min || end > upper_bound {
            return Err(Error::invalid(format!(
                "cron value \"{part}\" out of range ({min}..={upper_bound})"
            )));
        }
        let mut cur = start;
        while cur <= end {
            let normalized = if allow_seven_as_zero && cur == 7 { 0 } else { cur };
            vals.push(normalized);
            match cur.checked_add(step) {
                Some(n) => cur = n,
                None => break,
            }
        }
    }
    if vals.is_empty() {
        return Err(Error::invalid(format!("cron field \"{raw}\" matched no values")));
    }
    Ok((vals, wildcard))
}

/// Validates and parses a 5-field cron expression (`min hour dom month dow`) or preset
/// (`@hourly`, `@daily`, `@weekly`, `@monthly`).
pub fn validate_cron_expr(raw: &str) -> Result<CronSpec> {
    let trimmed = raw.trim();
    let expanded = match trimmed.to_ascii_lowercase().as_str() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        _ => trimmed,
    };
    let parts: Vec<&str> = expanded.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(Error::invalid(format!(
            "invalid cron_expr \"{raw}\": expected 5 fields (minute hour day-of-month month day-of-week) or @hourly/@daily/@weekly/@monthly"
        )));
    }
    let (mins, _) = parse_cron_field(parts[0], 0, 59, false)?;
    let (hrs, _) = parse_cron_field(parts[1], 0, 23, false)?;
    let (doms, dom_wildcard) = parse_cron_field(parts[2], 1, 31, false)?;
    let (mons, _) = parse_cron_field(parts[3], 1, 12, false)?;
    let (dows, dow_wildcard) = parse_cron_field(parts[4], 0, 6, true)?;

    let mut spec = CronSpec {
        minutes: [false; 60],
        hours: [false; 24],
        dom: [false; 32],
        months: [false; 13],
        dow: [false; 7],
        dom_wildcard,
        dow_wildcard,
    };
    for m in mins {
        spec.minutes[m as usize] = true;
    }
    for h in hrs {
        spec.hours[h as usize] = true;
    }
    for d in doms {
        spec.dom[d as usize] = true;
    }
    for mo in mons {
        spec.months[mo as usize] = true;
    }
    for w in dows {
        spec.dow[w as usize] = true;
    }
    Ok(spec)
}

impl CronSpec {
    fn day_matches(&self, day: u32, weekday_sun0: u32) -> bool {
        let dom_ok = self.dom[day as usize];
        let dow_ok = self.dow[weekday_sun0 as usize];
        if self.dom_wildcard && self.dow_wildcard {
            true
        } else if self.dom_wildcard {
            dow_ok
        } else if self.dow_wildcard {
            dom_ok
        } else {
            dom_ok || dow_ok
        }
    }

    /// Computes the next UTC fire time strictly after `after` (rounded up to the next minute).
    pub fn next_after(&self, after: DateTime<Utc>) -> Result<DateTime<Utc>> {
        let mut dt = Utc
            .with_ymd_and_hms(
                after.year(),
                after.month(),
                after.day(),
                after.hour(),
                after.minute(),
                0,
            )
            .single()
            .ok_or_else(|| Error::Internal("failed to construct UTC timestamp".into()))?
            + ChronoDuration::minutes(1);

        let limit = dt + ChronoDuration::days(366 * 5);
        while dt <= limit {
            if !self.months[dt.month() as usize] {
                let (ny, nm) = if dt.month() == 12 {
                    (dt.year() + 1, 1)
                } else {
                    (dt.year(), dt.month() + 1)
                };
                dt = Utc
                    .with_ymd_and_hms(ny, nm, 1, 0, 0, 0)
                    .single()
                    .ok_or_else(|| Error::Internal("invalid cron next month".into()))?;
                continue;
            }
            let dow_sun0 = dt.weekday().num_days_from_sunday();
            if !self.day_matches(dt.day(), dow_sun0) {
                let next_day = dt.date_naive().succ_opt().ok_or_else(|| {
                    Error::Internal("cron date overflow".into())
                })?;
                dt = Utc.from_utc_datetime(&next_day.and_hms_opt(0, 0, 0).unwrap());
                continue;
            }
            if !self.hours[dt.hour() as usize] {
                dt = dt
                    .with_minute(0)
                    .and_then(|d| d.with_second(0))
                    .unwrap_or(dt)
                    + ChronoDuration::hours(1);
                continue;
            }
            if !self.minutes[dt.minute() as usize] {
                dt += ChronoDuration::minutes(1);
                continue;
            }
            return Ok(dt);
        }
        Err(Error::invalid(
            "cron_expr has no matching run time within the next 5 years",
        ))
    }
}

/// Computes the next RFC 3339 UTC timestamp matching `cron_expr` strictly after `after`.
pub fn next_cron_time(cron_expr: &str, after: DateTime<Utc>) -> Result<String> {
    let spec = validate_cron_expr(cron_expr)?;
    let next = spec.next_after(after)?;
    Ok(next.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// Behavior when a synchronous `before_*` hook fails, times out, or has no online worker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailurePolicy {
    #[default]
    FailClosed,
    FailOpen,
}

impl FailurePolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FailClosed => "fail_closed",
            Self::FailOpen => "fail_open",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "fail_closed" => Ok(Self::FailClosed),
            "fail_open" => Ok(Self::FailOpen),
            other => Err(Error::invalid(format!(
                "invalid failure_policy \"{other}\": expected \"fail_closed\" or \"fail_open\""
            ))),
        }
    }
}

/// Ephemeral invocation token minting mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenMode {
    #[default]
    None,
    Scoped,
    DelegatedActor,
}

impl TokenMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Scoped => "scoped",
            Self::DelegatedActor => "delegated_actor",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "none" => Ok(Self::None),
            "scoped" => Ok(Self::Scoped),
            "delegated_actor" => Ok(Self::DelegatedActor),
            other => Err(Error::invalid(format!(
                "invalid token_mode \"{other}\": expected \"none\", \"scoped\", or \"delegated_actor\""
            ))),
        }
    }
}

/// Target scope of a Custom Action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionScope {
    Collection,
    Record,
    Global,
}

impl ActionScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::Record => "record",
            Self::Global => "global",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "collection" => Ok(Self::Collection),
            "record" => Ok(Self::Record),
            "global" => Ok(Self::Global),
            other => Err(Error::invalid(format!(
                "invalid action scope \"{other}\": expected \"collection\", \"record\", or \"global\""
            ))),
        }
    }
}

/// Sync vs async (AEP-151 Operation) execution mode for Custom Actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    Sync,
    Async,
}

impl ExecutionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Async => "async",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "sync" => Ok(Self::Sync),
            "async" => Ok(Self::Async),
            other => Err(Error::invalid(format!(
                "invalid execution_mode \"{other}\": expected \"sync\" or \"async\""
            ))),
        }
    }
}

/// Durable invocation status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationStatus {
    Pending,
    Leased,
    Succeeded,
    Failed,
    DeadLetter,
    TimedOut,
}

impl InvocationStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Leased => "leased",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::DeadLetter => "dead_letter",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "leased" => Ok(Self::Leased),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "dead_letter" => Ok(Self::DeadLetter),
            "timed_out" => Ok(Self::TimedOut),
            other => Err(Error::invalid(format!(
                "invalid invocation status \"{other}\""
            ))),
        }
    }
}

/// Structured decision returned by a synchronous `before_*` hook worker.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum BeforeHookDecision {
    Allow,
    Mutate {
        patch: Value,
    },
    Reject {
        #[serde(default = "default_reject_status")]
        status: u16,
        #[serde(default)]
        title: Option<String>,
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field_errors: Option<BTreeMap<String, String>>,
    },
    RequireProposal {
        #[serde(default)]
        title: Option<String>,
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<Value>,
    },
}

fn default_reject_status() -> u16 {
    422
}

/// Registered Pull Worker identity (`workers/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worker {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub disabled: bool,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat_time: Option<String>,
    pub metadata: Value,
    pub create_time: String,
    pub update_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatedWorker {
    pub worker: Worker,
    pub token: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateWorkerInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateWorkerInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub disabled: Option<bool>,
    #[serde(default)]
    pub metadata: Option<Value>,
}

/// Durable lifecycle hook resource (`hooks/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hook {
    pub path: String,
    pub id: String,
    pub display_name: String,
    pub description: String,
    pub collection: String,
    pub event: HookEvent,
    pub priority: i64,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_cel: Option<String>,
    pub transport: TransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    pub has_http_secret: bool,
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_config: Option<AiHandlerConfig>,
    pub timeout_ms: i64,
    pub failure_policy: FailurePolicy,
    pub max_attempts: i64,
    pub recheck_on_approval: bool,
    pub token_mode: TokenMode,
    pub token_scopes: Vec<String>,
    pub allow_self_trigger: bool,
    pub mutates_fields: Vec<String>,
    pub can_require_proposal: bool,
    pub create_time: String,
    pub update_time: String,
}

/// Compact public summary exposed on `GET /v1/types/{collection}`, OpenAPI, and `policies:explain`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookSummary {
    pub path: String,
    pub id: String,
    pub event: HookEvent,
    pub priority: i64,
    pub transport: TransportKind,
    pub failure_policy: FailurePolicy,
    pub mutates_fields: Vec<String>,
    pub can_require_proposal: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Hook {
    pub fn summary(&self) -> HookSummary {
        HookSummary {
            path: self.path.clone(),
            id: self.id.clone(),
            event: self.event,
            priority: self.priority,
            transport: self.transport,
            failure_policy: self.failure_policy,
            mutates_fields: self.mutates_fields.clone(),
            can_require_proposal: self.can_require_proposal,
            description: (!self.description.is_empty()).then(|| self.description.clone()),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateHookInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    pub collection: String,
    pub event: HookEvent,
    #[serde(default = "default_priority")]
    pub priority: i64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub filter_cel: Option<String>,
    pub transport: TransportKind,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub http_url: Option<String>,
    #[serde(default)]
    pub http_secret: Option<String>,
    #[serde(default)]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<AiHandlerConfig>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub failure_policy: FailurePolicy,
    #[serde(default = "default_hook_max_attempts")]
    pub max_attempts: i64,
    #[serde(default)]
    pub recheck_on_approval: bool,
    #[serde(default)]
    pub token_mode: TokenMode,
    #[serde(default)]
    pub token_scopes: Vec<String>,
    #[serde(default)]
    pub allow_self_trigger: bool,
    #[serde(default)]
    pub mutates_fields: Vec<String>,
    #[serde(default)]
    pub can_require_proposal: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateHookInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub filter_cel: Option<Option<String>>,
    #[serde(default)]
    pub transport: Option<TransportKind>,
    #[serde(default)]
    pub worker_id: Option<Option<String>>,
    #[serde(default)]
    pub http_url: Option<Option<String>>,
    #[serde(default)]
    pub http_secret: Option<Option<String>>,
    #[serde(default)]
    pub http_headers: Option<BTreeMap<String, String>>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<Option<AiHandlerConfig>>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub failure_policy: Option<FailurePolicy>,
    #[serde(default)]
    pub max_attempts: Option<i64>,
    #[serde(default)]
    pub recheck_on_approval: Option<bool>,
    #[serde(default)]
    pub token_mode: Option<TokenMode>,
    #[serde(default)]
    pub token_scopes: Option<Vec<String>>,
    #[serde(default)]
    pub allow_self_trigger: Option<bool>,
    #[serde(default)]
    pub mutates_fields: Option<Vec<String>>,
    #[serde(default)]
    pub can_require_proposal: Option<bool>,
}

/// Durable Custom Action resource (`actions/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Action {
    pub path: String,
    pub id: String,
    pub name: String,
    pub scope: ActionScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    pub display_name: String,
    pub description: String,
    pub enabled: bool,
    pub execution_mode: ExecutionMode,
    pub input_schema: Value,
    pub output_schema: Value,
    pub transport: TransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_url: Option<String>,
    pub has_http_secret: bool,
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_config: Option<AiHandlerConfig>,
    pub timeout_ms: i64,
    pub max_attempts: i64,
    pub allow_cel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_proposal_cel: Option<String>,
    pub expose_mcp: bool,
    pub token_mode: TokenMode,
    pub token_scopes: Vec<String>,
    pub create_time: String,
    pub update_time: String,
}

/// Compact summary exposed on `GET /v1/types/{collection}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionSummary {
    pub path: String,
    pub id: String,
    pub name: String,
    pub scope: ActionScope,
    pub execution_mode: ExecutionMode,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub expose_mcp: bool,
}

impl Action {
    pub fn summary(&self) -> ActionSummary {
        ActionSummary {
            path: self.path.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            scope: self.scope,
            execution_mode: self.execution_mode,
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
            expose_mcp: self.expose_mcp,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateActionInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub scope: ActionScope,
    #[serde(default)]
    pub collection: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub execution_mode: ExecutionMode,
    #[serde(default)]
    pub input_schema: Option<Value>,
    #[serde(default)]
    pub output_schema: Option<Value>,
    pub transport: TransportKind,
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default)]
    pub http_url: Option<String>,
    #[serde(default)]
    pub http_secret: Option<String>,
    #[serde(default)]
    pub http_headers: BTreeMap<String, String>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<AiHandlerConfig>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default = "default_action_max_attempts")]
    pub max_attempts: i64,
    #[serde(default = "default_allow_cel")]
    pub allow_cel: String,
    #[serde(default)]
    pub require_proposal_cel: Option<String>,
    #[serde(default = "default_true")]
    pub expose_mcp: bool,
    #[serde(default = "default_action_token_mode")]
    pub token_mode: TokenMode,
    #[serde(default)]
    pub token_scopes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateActionInput {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub execution_mode: Option<ExecutionMode>,
    #[serde(default)]
    pub input_schema: Option<Value>,
    #[serde(default)]
    pub output_schema: Option<Value>,
    #[serde(default)]
    pub transport: Option<TransportKind>,
    #[serde(default)]
    pub worker_id: Option<Option<String>>,
    #[serde(default)]
    pub http_url: Option<Option<String>>,
    #[serde(default)]
    pub http_secret: Option<Option<String>>,
    #[serde(default)]
    pub http_headers: Option<BTreeMap<String, String>>,
    #[serde(default, alias = "ai")]
    pub ai_config: Option<Option<AiHandlerConfig>>,
    #[serde(default)]
    pub timeout_ms: Option<i64>,
    #[serde(default)]
    pub max_attempts: Option<i64>,
    #[serde(default)]
    pub allow_cel: Option<String>,
    #[serde(default)]
    pub require_proposal_cel: Option<Option<String>>,
    #[serde(default)]
    pub expose_mcp: Option<bool>,
    #[serde(default)]
    pub token_mode: Option<TokenMode>,
    #[serde(default)]
    pub token_scopes: Option<Vec<String>>,
}

/// Durable invocation record (`invocations/{id}`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invocation {
    pub path: String,
    pub id: String,
    pub kind: String,
    pub mode: ExecutionMode,
    pub target_kind: String,
    pub target_id: String,
    pub transport: TransportKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    pub status: InvocationStatus,
    pub attempt: i64,
    pub max_attempts: i64,
    pub next_attempt_time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expire_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    pub actor_path: String,
    pub trigger_depth: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_hook: Option<String>,
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    pub create_time: String,
    pub update_time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complete_time: Option<String>,
}

/// Placeholder substituted for sensitive one-time auth tokens on read and terminal persistence.
pub const REDACTED_SECRET_PLACEHOLDER: &str = "[redacted]";

/// Returns true for auth lifecycle invocation kinds whose payloads carry one-time tokens.
pub fn is_sensitive_auth_kind(kind: &str) -> bool {
    matches!(
        kind,
        "auth_invite_created"
            | "auth_password_reset_requested"
            | "auth_email_verification_requested"
    )
}

/// Replaces one-time secret fields in an auth lifecycle invocation payload with `"[redacted]"`.
/// Returns `true` if any field was modified.
pub fn scrub_sensitive_invocation_payload(kind: &str, payload: &mut Value) -> bool {
    if !is_sensitive_auth_kind(kind) {
        return false;
    }
    let Some(obj) = payload.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for key in ["verification_token", "token"] {
        if let Some(val) = obj.get(key) {
            if !val.is_null() && val.as_str() != Some(REDACTED_SECRET_PLACEHOLDER) {
                obj.insert(key.into(), Value::String(REDACTED_SECRET_PLACEHOLDER.into()));
                changed = true;
            }
        }
    }
    changed
}

impl Invocation {
    /// Returns a copy safe to expose through admin read endpoints (`GET /v1/invocations*`),
    /// masking one-time auth tokens while preserving non-secret delivery metadata.
    pub fn redacted_for_read(mut self) -> Self {
        scrub_sensitive_invocation_payload(&self.kind, &mut self.payload);
        self
    }
}

/// Context passed into transactional record writes to atomically enqueue matching `after_*` hooks.
#[derive(Debug, Clone)]
pub struct OutboxEventContext {
    pub actor: ActorContext,
    pub actor_path: String,
    pub changed_fields: Vec<String>,
    pub max_trigger_depth: u8,
    /// Optional top-level fields merged into the invocation payload (e.g. `invite` on `users` signup).
    pub extra_payload: Option<Value>,
}

impl OutboxEventContext {
    pub fn from_actor(actor: ActorContext, changed_fields: Vec<String>) -> Self {
        let actor_path = actor.path.clone();
        Self {
            actor,
            actor_path,
            changed_fields,
            max_trigger_depth: DEFAULT_MAX_TRIGGER_DEPTH,
            extra_payload: None,
        }
    }

    pub fn with_extra_payload(mut self, extra: Value) -> Self {
        self.extra_payload = Some(extra);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListInvocationsParams {
    pub target_kind: Option<String>,
    pub target_id: Option<String>,
    pub worker_id: Option<String>,
    pub collection: Option<String>,
    pub status: Option<InvocationStatus>,
    pub limit: Option<i64>,
}

fn default_priority() -> i64 {
    100
}

fn default_true() -> bool {
    true
}

fn default_hook_max_attempts() -> i64 {
    5
}

fn default_action_max_attempts() -> i64 {
    3
}

fn default_allow_cel() -> String {
    "false".to_string()
}

fn default_action_token_mode() -> TokenMode {
    TokenMode::DelegatedActor
}

fn normalize_worker_id(raw: &str) -> Result<String> {
    let id = raw.trim().strip_prefix("workers/").unwrap_or(raw.trim());
    ids::validate(id)?;
    Ok(id.to_string())
}

fn validate_http_url(url: &str) -> Result<String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err(Error::invalid(
            "http_url must start with https:// or http://",
        ));
    }
    if trimmed.len() > 2048 {
        return Err(Error::invalid("http_url is too long"));
    }
    Ok(trimmed.to_string())
}

fn validate_automation_collection(collection: &str) -> Result<()> {
    if collection == "users" {
        Ok(())
    } else {
        crate::schema::validate_collection_key(collection)
    }
}

fn validate_ai_config(cfg: &AiHandlerConfig) -> Result<AiHandlerConfig> {
    let prompt = cfg.prompt.trim().to_string();
    if prompt.is_empty() && cfg.blob_fields.is_empty() {
        return Err(Error::invalid(
            "ai_config.prompt (or ai_config.blob_fields) must not be empty",
        ));
    }
    if let Some(ref tier) = cfg.tier {
        let t = tier.trim();
        if !t.is_empty() && !matches!(t, "fast" | "smart" | "vision") {
            return Err(Error::invalid(format!(
                "ai_config.tier must be \"fast\", \"smart\", or \"vision\" (got \"{t}\")"
            )));
        }
    }
    if let Some(ref sch) = cfg.output_schema {
        validate_schema_object(sch, "ai_config.output_schema")?;
    }
    if let Some(ref coll) = cfg.target_collection {
        let trimmed = coll.trim();
        if !trimmed.is_empty() {
            validate_automation_collection(trimmed)?;
        }
    }
    if cfg.max_tokens == Some(0) {
        return Err(Error::invalid("ai_config.max_tokens must be >= 1"));
    }
    let mut normalized = cfg.clone();
    normalized.prompt = prompt;
    normalized.system = normalized
        .system
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    normalized.tier = normalized
        .tier
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    normalized.target_collection = normalized
        .target_collection
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    normalized.proposal_title = normalized
        .proposal_title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    normalized.proposal_reason = normalized
        .proposal_reason
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    Ok(normalized)
}

fn validate_transport_fields(
    conn: &Connection,
    transport: TransportKind,
    worker_id: Option<&str>,
    http_url: Option<&str>,
    ai_config: Option<&AiHandlerConfig>,
) -> Result<(Option<String>, Option<String>, Option<AiHandlerConfig>)> {
    match transport {
        TransportKind::Pull => {
            let wid = worker_id
                .map(normalize_worker_id)
                .transpose()?
                .ok_or_else(|| Error::invalid("worker_id is required for transport \"pull\""))?;
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM workers WHERE id = ?1",
                    params![wid],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("workers/{wid} not found")));
            }
            Ok((Some(wid), None, None))
        }
        TransportKind::Http => {
            let url = http_url
                .map(validate_http_url)
                .transpose()?
                .ok_or_else(|| Error::invalid("http_url is required for transport \"http\""))?;
            Ok((None, Some(url), None))
        }
        TransportKind::Ai => {
            let cfg = ai_config
                .ok_or_else(|| Error::invalid("ai_config is required for transport \"ai\""))?;
            let validated = validate_ai_config(cfg)?;
            Ok((None, None, Some(validated)))
        }
    }
}

fn validate_schema_object(val: &Value, label: &str) -> Result<()> {
    if !val.is_object() {
        return Err(Error::invalid(format!("{label} must be a JSON object")));
    }
    Ok(())
}

fn validate_timeout(timeout_ms: i64, is_sync_before: bool) -> Result<i64> {
    let max = if is_sync_before {
        MAX_BEFORE_TIMEOUT_MS
    } else {
        MAX_ASYNC_TIMEOUT_MS
    };
    if !(100..=max).contains(&timeout_ms) {
        return Err(Error::invalid(format!(
            "timeout_ms must be between 100 and {max}"
        )));
    }
    Ok(timeout_ms)
}

fn validate_max_attempts(max_attempts: i64) -> Result<i64> {
    if !(1..=20).contains(&max_attempts) {
        return Err(Error::invalid("max_attempts must be between 1 and 20"));
    }
    Ok(max_attempts)
}

fn backoff_seconds(attempt: i64) -> i64 {
    let exp = (attempt.max(1) - 1).min(8) as u32;
    let base = 2_i64.saturating_pow(exp);
    base.min(300)
}

fn worker_from_row(r: &SqlRow, online_cutoff: &str) -> Result<Worker> {
    let id: String = r.get(0)?;
    let disabled: i64 = r.get(3)?;
    let last_hb: Option<String> = r.get(4)?;
    let meta_s: String = r.get(5)?;
    let online = disabled == 0
        && last_hb
            .as_deref()
            .is_some_and(|ts| ts >= online_cutoff);
    Ok(Worker {
        path: format!("workers/{id}"),
        id,
        display_name: r.get(1)?,
        description: r.get(2)?,
        disabled: disabled != 0,
        online,
        last_heartbeat_time: last_hb,
        metadata: serde_json::from_str(&meta_s).unwrap_or_else(|_| json!({})),
        create_time: r.get(6)?,
        update_time: r.get(7)?,
    })
}

fn hook_from_row(r: &SqlRow) -> Result<Hook> {
    let id: String = r.get(0)?;
    let event_s: String = r.get(4)?;
    let transport_s: String = r.get(8)?;
    let headers_s: String = r.get(11)?;
    let ai_s: Option<String> = r.get(12)?;
    let fp_s: String = r.get(14)?;
    let tm_s: String = r.get(17)?;
    let scopes_s: String = r.get(18)?;
    let mutates_s: String = r.get(20)?;
    let has_secret: i64 = r.get(24)?;
    Ok(Hook {
        path: format!("hooks/{id}"),
        id,
        display_name: r.get(1)?,
        description: r.get(2)?,
        collection: r.get(3)?,
        event: HookEvent::parse(&event_s).unwrap_or(HookEvent::AfterCreate),
        priority: r.get(5)?,
        enabled: r.get::<i64>(6)? != 0,
        filter_cel: r.get(7)?,
        transport: TransportKind::parse(&transport_s).unwrap_or(TransportKind::Pull),
        worker_id: r.get(9)?,
        http_url: r.get(10)?,
        has_http_secret: has_secret != 0,
        http_headers: serde_json::from_str(&headers_s).unwrap_or_default(),
        ai_config: ai_s.and_then(|s| serde_json::from_str(&s).ok()),
        timeout_ms: r.get(13)?,
        failure_policy: FailurePolicy::parse(&fp_s).unwrap_or(FailurePolicy::FailClosed),
        max_attempts: r.get(15)?,
        recheck_on_approval: r.get::<i64>(16)? != 0,
        token_mode: TokenMode::parse(&tm_s).unwrap_or(TokenMode::None),
        token_scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        allow_self_trigger: r.get::<i64>(19)? != 0,
        mutates_fields: serde_json::from_str(&mutates_s).unwrap_or_default(),
        can_require_proposal: r.get::<i64>(21)? != 0,
        create_time: r.get(22)?,
        update_time: r.get(23)?,
    })
}

fn action_from_row(r: &SqlRow) -> Result<Action> {
    let id: String = r.get(0)?;
    let scope_s: String = r.get(2)?;
    let mode_s: String = r.get(7)?;
    let in_s: String = r.get(8)?;
    let out_s: String = r.get(9)?;
    let transport_s: String = r.get(10)?;
    let headers_s: String = r.get(13)?;
    let ai_s: Option<String> = r.get(14)?;
    let tm_s: String = r.get(20)?;
    let scopes_s: String = r.get(21)?;
    let has_secret: i64 = r.get(24)?;
    Ok(Action {
        path: format!("actions/{id}"),
        id,
        name: r.get(1)?,
        scope: ActionScope::parse(&scope_s).unwrap_or(ActionScope::Collection),
        collection: r.get(3)?,
        display_name: r.get(4)?,
        description: r.get(5)?,
        enabled: r.get::<i64>(6)? != 0,
        execution_mode: ExecutionMode::parse(&mode_s).unwrap_or(ExecutionMode::Sync),
        input_schema: serde_json::from_str(&in_s)
            .unwrap_or_else(|_| json!({"type":"object","properties":{}})),
        output_schema: serde_json::from_str(&out_s).unwrap_or_else(|_| json!({"type":"object"})),
        transport: TransportKind::parse(&transport_s).unwrap_or(TransportKind::Pull),
        worker_id: r.get(11)?,
        http_url: r.get(12)?,
        has_http_secret: has_secret != 0,
        http_headers: serde_json::from_str(&headers_s).unwrap_or_default(),
        ai_config: ai_s.and_then(|s| serde_json::from_str(&s).ok()),
        timeout_ms: r.get(15)?,
        max_attempts: r.get(16)?,
        allow_cel: r.get(17)?,
        require_proposal_cel: r.get(18)?,
        expose_mcp: r.get::<i64>(19)? != 0,
        token_mode: TokenMode::parse(&tm_s).unwrap_or(TokenMode::DelegatedActor),
        token_scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        create_time: r.get(22)?,
        update_time: r.get(23)?,
    })
}

fn schedule_from_row(r: &SqlRow) -> Result<Schedule> {
    let id: String = r.get(0)?;
    let tk_s: String = r.get(6)?;
    let headers_s: String = r.get(10)?;
    let ai_s: Option<String> = r.get(11)?;
    let input_s: String = r.get(12)?;
    let tm_s: String = r.get(15)?;
    let scopes_s: String = r.get(16)?;
    let has_secret: i64 = r.get(21)?;
    Ok(Schedule {
        path: format!("schedules/{id}"),
        id,
        display_name: r.get(1)?,
        description: r.get(2)?,
        cron_expr: r.get(3)?,
        timezone: r.get(4)?,
        enabled: r.get::<i64>(5)? != 0,
        target_kind: ScheduleTargetKind::parse(&tk_s).unwrap_or(ScheduleTargetKind::Ai),
        action_id: r.get(7)?,
        worker_id: r.get(8)?,
        http_url: r.get(9)?,
        has_http_secret: has_secret != 0,
        http_headers: serde_json::from_str(&headers_s).unwrap_or_default(),
        ai_config: ai_s.and_then(|s| serde_json::from_str(&s).ok()),
        input: serde_json::from_str(&input_s).unwrap_or_else(|_| json!({})),
        timeout_ms: r.get(13)?,
        max_attempts: r.get(14)?,
        token_mode: TokenMode::parse(&tm_s).unwrap_or(TokenMode::Scoped),
        token_scopes: serde_json::from_str(&scopes_s).unwrap_or_default(),
        last_run_time: r.get(17)?,
        next_run_time: r.get(18)?,
        create_time: r.get(19)?,
        update_time: r.get(20)?,
    })
}

fn invocation_from_row(r: &SqlRow) -> Result<Invocation> {
    let id: String = r.get(0)?;
    let mode_s: String = r.get(2)?;
    let transport_s: String = r.get(5)?;
    let status_s: String = r.get(8)?;
    let depth: i64 = r.get(17)?;
    let payload_s: String = r.get(19)?;
    let result_s: Option<String> = r.get(20)?;
    let error_s: Option<String> = r.get(21)?;
    Ok(Invocation {
        path: format!("invocations/{id}"),
        id,
        kind: r.get(1)?,
        mode: ExecutionMode::parse(&mode_s).unwrap_or(ExecutionMode::Async),
        target_kind: r.get(3)?,
        target_id: r.get(4)?,
        transport: TransportKind::parse(&transport_s).unwrap_or(TransportKind::Pull),
        worker_id: r.get(6)?,
        operation_id: r.get(7)?,
        status: InvocationStatus::parse(&status_s).unwrap_or(InvocationStatus::Pending),
        attempt: r.get(9)?,
        max_attempts: r.get(10)?,
        next_attempt_time: r.get(11)?,
        lease_token: r.get(12)?,
        lease_expire_time: r.get(13)?,
        collection: r.get(14)?,
        record_id: r.get(15)?,
        actor_path: r.get(16)?,
        trigger_depth: depth.clamp(0, u8::MAX as i64) as u8,
        origin_hook: r.get(18)?,
        payload: serde_json::from_str(&payload_s).unwrap_or_else(|_| json!({})),
        result: result_s.and_then(|s| serde_json::from_str(&s).ok()),
        error: error_s.and_then(|s| serde_json::from_str(&s).ok()),
        duration_ms: r.get(22)?,
        create_time: r.get(23)?,
        update_time: r.get(24)?,
        complete_time: r.get(25)?,
    })
}

const HOOK_SELECT: &str = "
    SELECT h.id, h.display_name, h.description, h.collection, h.event, h.priority, h.enabled,
           h.filter_cel, h.transport, h.worker_id, h.http_url, h.http_headers_json,
           h.ai_config_json, h.timeout_ms,
           h.failure_policy, h.max_attempts, h.recheck_on_approval, h.token_mode,
           h.token_scopes_json, h.allow_self_trigger, h.mutates_fields_json,
           h.can_require_proposal, h.create_time, h.update_time,
           EXISTS(SELECT 1 FROM hook_secrets s WHERE s.target_kind = 'hook' AND s.target_id = h.id)
    FROM hooks h
";

const ACTION_SELECT: &str = "
    SELECT a.id, a.name, a.scope, a.collection, a.display_name, a.description, a.enabled,
           a.execution_mode, a.input_schema_json, a.output_schema_json, a.transport, a.worker_id,
           a.http_url, a.http_headers_json, a.ai_config_json, a.timeout_ms, a.max_attempts,
           a.allow_cel, a.require_proposal_cel, a.expose_mcp, a.token_mode, a.token_scopes_json,
           a.create_time, a.update_time,
           EXISTS(SELECT 1 FROM hook_secrets s WHERE s.target_kind = 'action' AND s.target_id = a.id)
    FROM actions a
";

const SCHEDULE_SELECT: &str = "
    SELECT sc.id, sc.display_name, sc.description, sc.cron_expr, sc.timezone, sc.enabled,
           sc.target_kind, sc.action_id, sc.worker_id, sc.http_url, sc.http_headers_json,
           sc.ai_config_json, sc.input_json, sc.timeout_ms, sc.max_attempts, sc.token_mode,
           sc.token_scopes_json, sc.last_run_time, sc.next_run_time, sc.create_time, sc.update_time,
           EXISTS(SELECT 1 FROM hook_secrets s WHERE s.target_kind = 'schedule' AND s.target_id = sc.id)
    FROM schedules sc
";

const INVOCATION_SELECT: &str = "
    SELECT id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
           status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
           collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
           result_json, error_json, duration_ms, create_time, update_time, complete_time
    FROM invocations
";

fn set_secret_on_tx(
    tx: &Connection,
    target_kind: &str,
    target_id: &str,
    secret: Option<&str>,
    now: &str,
) -> Result<()> {
    match secret.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            tx.execute(
                "INSERT INTO hook_secrets (target_kind, target_id, signing_secret, update_time)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (target_kind, target_id)
                 DO UPDATE SET signing_secret = excluded.signing_secret, update_time = excluded.update_time",
                params![target_kind, target_id, s, now],
            )?;
        }
        None => {
            tx.execute(
                "DELETE FROM hook_secrets WHERE target_kind = ?1 AND target_id = ?2",
                params![target_kind, target_id],
            )?;
        }
    }
    Ok(())
}

/// Atomically enqueues matching `after_proposal_create` or `after_proposal_decide` hooks inside
/// the caller's SQLite write transaction.
pub(crate) fn enqueue_proposal_hooks_on_tx(
    tx: &Connection,
    event: HookEvent,
    proposal: &Proposal,
    actor: &ActorContext,
) -> Result<Vec<Invocation>> {
    if !event.is_proposal_event() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "{HOOK_SELECT}
         WHERE h.enabled = 1
           AND h.event = ?1
           AND (h.collection = 'proposals' OR h.collection = '*')
         ORDER BY h.priority ASC, h.id ASC"
    );
    let hooks: Vec<Hook> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(params![event.as_str()], hook_from_row)?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    if hooks.is_empty() {
        return Ok(Vec::new());
    }

    let prop_json = serde_json::to_value(proposal)
        .map_err(|e| Error::Internal(format!("can't serialize proposal: {e}")))?;
    let actor_json = actor.to_cel_value();
    let now = timefmt::now();
    let mut created = Vec::new();

    for hook in hooks {
        let hook_path = format!("hooks/{}", hook.id);
        if !hook.allow_self_trigger
            && actor.origin_hook.as_deref().is_some_and(|o| o == hook_path)
        {
            continue;
        }
        if let Some(ref cel) = hook.filter_cel {
            let eval_ctx = PolicyEvalContext {
                actor,
                record: Some(&prop_json),
                next: Some(&prop_json),
                input: Some(&prop_json),
                changed_fields: &[],
                ref_resolver: None,
                grant_checker: None,
            };
            if !eval_policy_condition(cel, &eval_ctx).unwrap_or(false) {
                continue;
            }
        }
        let inv_id = ids::generate("inv");
        let payload = json!({
            "invocation_id": inv_id,
            "kind": event.as_str(),
            "hook": hook_path,
            "collection": "proposals",
            "path": proposal.path,
            "record_id": proposal.id,
            "proposal": prop_json,
            "record": prop_json,
            "next": prop_json,
            "actor": actor_json,
            "trigger_depth": actor.trigger_depth,
            "origin_hook": actor.origin_hook,
        });
        let payload_s = serde_json::to_string(&payload)
            .map_err(|e| Error::Internal(format!("can't serialize proposal hook payload: {e}")))?;

        let (status, err_json, complete_time) = if actor.trigger_depth >= DEFAULT_MAX_TRIGGER_DEPTH
        {
            let err = json!({
                "type": "about:blank",
                "title": "Trigger recursion limit exceeded",
                "status": 422,
                "detail": format!(
                    "hook trigger depth limit ({DEFAULT_MAX_TRIGGER_DEPTH}) exceeded for {hook_path}"
                ),
            });
            (
                InvocationStatus::Failed.as_str(),
                Some(serde_json::to_string(&err).unwrap_or_default()),
                Some(now.clone()),
            )
        } else {
            (InvocationStatus::Pending.as_str(), None, None)
        };

        tx.execute(
            "INSERT INTO invocations (
                id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                result_json, error_json, duration_ms, create_time, update_time, complete_time
             ) VALUES (
                ?1, ?2, 'async', 'hook', ?3, ?4, ?5, NULL,
                ?6, 0, ?7, ?8, NULL, NULL,
                'proposals', ?9, ?10, ?11, ?12, ?13,
                NULL, ?14, NULL, ?8, ?8, ?15
             )",
            params![
                inv_id,
                event.as_str(),
                hook.id,
                hook.transport.as_str(),
                hook.worker_id,
                status,
                hook.max_attempts,
                now,
                proposal.id,
                actor.path,
                actor.trigger_depth as i64,
                actor.origin_hook,
                payload_s,
                err_json,
                complete_time,
            ],
        )?;
        created.push(get_invocation_conn(tx, &inv_id)?);
    }

    Ok(created)
}

/// Inputs for atomically enqueueing `auth_*` lifecycle hooks (`collection: "auth"`).
pub(crate) struct AuthHookEventInput<'a> {
    pub token_id: &'a str,
    pub token_kind: &'a str,
    pub verification_token: &'a str,
    pub email: Option<&'a str>,
    pub principal: Option<&'a str>,
    pub groups: &'a [String],
    pub metadata: Option<&'a Value>,
    pub expire_time: &'a str,
    pub created_by: &'a str,
    pub actor: &'a ActorContext,
}

/// Returns `true` if at least one enabled hook listens for the given `auth_*` lifecycle event.
pub(crate) fn has_enabled_auth_hook_conn(conn: &Connection, event: HookEvent) -> Result<bool> {
    if !event.is_auth_event() {
        return Ok(false);
    }
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM hooks
             WHERE enabled = 1
               AND collection = 'auth'
               AND event = ?1
               AND transport != 'ai'
             LIMIT 1",
            params![event.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Atomically enqueues matching `auth_*` lifecycle hooks (`collection: "auth"`) inside the
/// caller's SQLite write transaction.
pub(crate) fn enqueue_auth_hooks_on_tx(
    tx: &Connection,
    event: HookEvent,
    input: &AuthHookEventInput<'_>,
) -> Result<Vec<Invocation>> {
    if !event.is_auth_event() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "{HOOK_SELECT}
         WHERE h.enabled = 1
           AND h.event = ?1
           AND h.collection = 'auth'
           AND h.transport != 'ai'
         ORDER BY h.priority ASC, h.id ASC"
    );
    let hooks: Vec<Hook> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(params![event.as_str()], hook_from_row)?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    if hooks.is_empty() {
        return Ok(Vec::new());
    }

    let metadata_val = input.metadata.cloned().unwrap_or_else(|| json!({}));
    // Never expose the raw `verification_token` to `filter_cel`.
    let filter_record = json!({
        "id": input.token_id,
        "kind": input.token_kind,
        "email": input.email,
        "principal": input.principal,
        "groups": input.groups,
        "metadata": metadata_val,
        "expire_time": input.expire_time,
        "created_by": input.created_by,
    });
    let actor_json = input.actor.to_cel_value();
    let now = timefmt::now();
    let mut created = Vec::new();

    for hook in hooks {
        let hook_path = format!("hooks/{}", hook.id);
        if !hook.allow_self_trigger
            && input
                .actor
                .origin_hook
                .as_deref()
                .is_some_and(|o| o == hook_path)
        {
            continue;
        }
        if let Some(ref cel) = hook.filter_cel {
            let eval_ctx = PolicyEvalContext {
                actor: input.actor,
                record: Some(&filter_record),
                next: Some(&filter_record),
                input: Some(&filter_record),
                changed_fields: &[],
                ref_resolver: None,
                grant_checker: None,
            };
            if !eval_policy_condition(cel, &eval_ctx).unwrap_or(false) {
                continue;
            }
        }

        let inv_id = ids::generate("inv");
        let mut payload = json!({
            "invocation_id": inv_id,
            "kind": event.as_str(),
            "hook": hook_path,
            "collection": "auth",
            "path": format!("auth/{}", input.token_id),
            "record_id": input.token_id,
            "token_id": input.token_id,
            "token_kind": input.token_kind,
            "verification_token": input.verification_token,
            "email": input.email,
            "principal": input.principal,
            "groups": input.groups,
            "metadata": metadata_val,
            "expire_time": input.expire_time,
            "created_by": input.created_by,
            "actor": actor_json,
            "trigger_depth": input.actor.trigger_depth,
            "origin_hook": input.actor.origin_hook,
        });

        let (status, err_json, complete_time) =
            if input.actor.trigger_depth >= DEFAULT_MAX_TRIGGER_DEPTH {
                scrub_sensitive_invocation_payload(event.as_str(), &mut payload);
                let err = json!({
                    "type": "about:blank",
                    "title": "Trigger recursion limit exceeded",
                    "status": 422,
                    "detail": format!(
                        "hook trigger depth limit ({DEFAULT_MAX_TRIGGER_DEPTH}) exceeded for {hook_path}"
                    ),
                });
                (
                    InvocationStatus::Failed.as_str(),
                    Some(serde_json::to_string(&err).unwrap_or_default()),
                    Some(now.clone()),
                )
            } else {
                (InvocationStatus::Pending.as_str(), None, None)
            };

        let payload_s = serde_json::to_string(&payload)
            .map_err(|e| Error::Internal(format!("can't serialize auth hook payload: {e}")))?;

        tx.execute(
            "INSERT INTO invocations (
                id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                result_json, error_json, duration_ms, create_time, update_time, complete_time
             ) VALUES (
                ?1, ?2, 'async', 'hook', ?3, ?4, ?5, NULL,
                ?6, 0, ?7, ?8, NULL, NULL,
                'auth', ?9, ?10, ?11, ?12, ?13,
                NULL, ?14, NULL, ?8, ?8, ?15
             )",
            params![
                inv_id,
                event.as_str(),
                hook.id,
                hook.transport.as_str(),
                hook.worker_id,
                status,
                hook.max_attempts,
                now,
                input.token_id,
                input.actor.path,
                input.actor.trigger_depth as i64,
                input.actor.origin_hook,
                payload_s,
                err_json,
                complete_time,
            ],
        )?;
        created.push(get_invocation_conn(tx, &inv_id)?);
    }

    Ok(created)
}

fn scrub_invocation_payload_on_tx(
    tx: &Connection,
    id: &str,
    kind: &str,
    payload: &Value,
) -> Result<()> {
    let mut scrubbed = payload.clone();
    if scrub_sensitive_invocation_payload(kind, &mut scrubbed) {
        let payload_s = serde_json::to_string(&scrubbed)
            .map_err(|e| Error::Internal(format!("can't serialize scrubbed payload: {e}")))?;
        tx.execute(
            "UPDATE invocations SET payload_json = ?2 WHERE id = ?1",
            params![id, payload_s],
        )?;
    }
    Ok(())
}

/// Atomically enqueues matching `after_*` hooks inside the caller's SQLite write transaction.
///
/// Called directly inside `Store::create_as_with_outbox`, `update_as_with_outbox`,
/// `delete_as_with_outbox`, and proposal approval so post-commit reactions are never lost.
pub(crate) fn enqueue_after_hooks_on_tx(
    tx: &Connection,
    collection: &str,
    event: HookEvent,
    record: &Resource,
    before_snapshot: Option<&Value>,
    ctx: &OutboxEventContext,
) -> Result<Vec<Invocation>> {
    if !event.is_after() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "{HOOK_SELECT}
         WHERE h.enabled = 1
           AND h.event = ?1
           AND (h.collection = ?2 OR h.collection = '*')
         ORDER BY h.priority ASC, h.id ASC"
    );
    let hooks: Vec<Hook> = {
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(params![event.as_str(), collection], hook_from_row)?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    if hooks.is_empty() {
        return Ok(Vec::new());
    }

    let record_json = record.to_json();
    let actor_json = ctx.actor.to_cel_value();
    let now = timefmt::now();
    let mut created = Vec::new();

    for hook in hooks {
        let hook_path = format!("hooks/{}", hook.id);
        // Loop suppression: skip re-triggering the exact same hook on its own write unless opted in.
        if !hook.allow_self_trigger
            && ctx
                .actor
                .origin_hook
                .as_deref()
                .is_some_and(|o| o == hook_path)
        {
            continue;
        }

        // Optional CEL predicate filter.
        if let Some(ref cel) = hook.filter_cel {
            let eval_ctx = PolicyEvalContext {
                actor: &ctx.actor,
                record: before_snapshot.or(Some(&record_json)),
                next: Some(&record_json),
                input: Some(&record_json),
                changed_fields: &ctx.changed_fields,
                ref_resolver: None,
                grant_checker: None,
            };
            if !eval_policy_condition(cel, &eval_ctx).unwrap_or(false) {
                continue;
            }
        }

        let inv_id = ids::generate("inv");
        let mut payload = json!({
            "invocation_id": inv_id,
            "kind": event.as_str(),
            "hook": hook_path,
            "collection": collection,
            "path": record.path(),
            "record_id": record.id,
            "actor": actor_json,
            "before": before_snapshot,
            "record": record_json,
            "next": record_json,
            "changed_fields": ctx.changed_fields,
            "trigger_depth": ctx.actor.trigger_depth,
            "origin_hook": ctx.actor.origin_hook,
        });
        if !record.parent.is_empty() {
            payload["parent"] = Value::String(record.parent.clone());
        }
        if let Some(Value::Object(extra)) = ctx.extra_payload.as_ref() {
            if let Some(obj) = payload.as_object_mut() {
                for (k, v) in extra {
                    if !obj.contains_key(k) {
                        obj.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        let payload_s = serde_json::to_string(&payload)
            .map_err(|e| Error::Internal(format!("can't serialize invocation payload: {e}")))?;

        let (status, err_json, complete_time) = if ctx.actor.trigger_depth >= ctx.max_trigger_depth
        {
            let err = json!({
                "type": "about:blank",
                "title": "Trigger recursion limit exceeded",
                "status": 422,
                "detail": format!(
                    "hook trigger depth limit ({}) exceeded for {}",
                    ctx.max_trigger_depth, hook_path
                ),
            });
            (
                InvocationStatus::Failed.as_str(),
                Some(serde_json::to_string(&err).unwrap_or_default()),
                Some(now.clone()),
            )
        } else {
            (InvocationStatus::Pending.as_str(), None, None)
        };

        tx.execute(
            "INSERT INTO invocations (
                id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                result_json, error_json, duration_ms, create_time, update_time, complete_time
             ) VALUES (
                ?1, ?2, 'async', 'hook', ?3, ?4, ?5, NULL,
                ?6, 0, ?7, ?8, NULL, NULL,
                ?9, ?10, ?11, ?12, ?13, ?14,
                NULL, ?15, NULL, ?8, ?8, ?16
             )",
            params![
                inv_id,
                event.as_str(),
                hook.id,
                hook.transport.as_str(),
                hook.worker_id,
                status,
                hook.max_attempts,
                now,
                collection,
                record.id,
                ctx.actor_path,
                ctx.actor.trigger_depth as i64,
                ctx.actor.origin_hook,
                payload_s,
                err_json,
                complete_time,
            ],
        )?;

        let row = get_invocation_conn(tx, &inv_id)?;
        created.push(row);
    }

    Ok(created)
}

/// Atomically enqueues a pending async Custom Action invocation inside an existing SQLite transaction
/// (used when a human approves a `ProposalChange::ActionInvoke` proposal).
#[allow(clippy::too_many_arguments)]
pub(crate) fn enqueue_action_invocation_on_tx(
    tx: &Connection,
    action_id: &str,
    collection: Option<&str>,
    record_id: Option<&str>,
    record_snapshot: Option<&Value>,
    input: &Value,
    actor: &ActorContext,
    operation_id: Option<&str>,
) -> Result<Invocation> {
    let action = get_action_conn(tx, action_id)?;
    if !action.enabled {
        return Err(Error::FailedPrecondition(format!(
            "{} is disabled",
            action.path
        )));
    }
    let inv_id = ids::generate("inv");
    let now = timefmt::now();
    let payload = json!({
        "invocation_id": inv_id,
        "kind": "action",
        "action": action.path,
        "action_name": action.name,
        "scope": action.scope.as_str(),
        "collection": collection,
        "record_id": record_id,
        "record": record_snapshot,
        "input": input,
        "actor": actor.to_cel_value(),
        "trigger_depth": actor.trigger_depth,
        "origin_hook": actor.origin_hook,
        "operation": operation_id.map(|oid| format!("operations/{oid}")),
    });
    let payload_s = serde_json::to_string(&payload)
        .map_err(|e| Error::Internal(format!("can't serialize action payload: {e}")))?;
    tx.execute(
        "INSERT INTO invocations (
            id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
            status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
            collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
            result_json, error_json, duration_ms, create_time, update_time, complete_time
         ) VALUES (
            ?1, 'action', 'async', 'action', ?2, ?3, ?4, ?5,
            'pending', 0, ?6, ?7, NULL, NULL,
            ?8, ?9, ?10, ?11, ?12, ?13,
            NULL, NULL, NULL, ?7, ?7, NULL
         )",
        params![
            inv_id,
            action.id,
            action.transport.as_str(),
            action.worker_id,
            operation_id,
            action.max_attempts,
            now,
            collection,
            record_id,
            actor.path,
            actor.trigger_depth as i64,
            actor.origin_hook,
            payload_s,
        ],
    )?;
    get_invocation_conn(tx, &inv_id)
}

fn get_invocation_conn(conn: &Connection, id: &str) -> Result<Invocation> {
    let sql = format!("{INVOCATION_SELECT} WHERE id = ?1");
    conn.query_row(&sql, params![id], invocation_from_row)
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("invocations/{id} not found")))
}

fn get_hook_conn(conn: &Connection, id: &str) -> Result<Hook> {
    let sql = format!("{HOOK_SELECT} WHERE h.id = ?1");
    conn.query_row(&sql, params![id], hook_from_row)
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("hooks/{id} not found")))
}

fn get_action_conn(conn: &Connection, id: &str) -> Result<Action> {
    let sql = format!("{ACTION_SELECT} WHERE a.id = ?1");
    conn.query_row(&sql, params![id], action_from_row)
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("actions/{id} not found")))
}

fn get_schedule_conn(conn: &Connection, id: &str) -> Result<Schedule> {
    let sql = format!("{SCHEDULE_SELECT} WHERE sc.id = ?1");
    conn.query_row(&sql, params![id], schedule_from_row)
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("schedules/{id} not found")))
}

#[allow(clippy::type_complexity)]
fn validate_schedule_target(
    conn: &Connection,
    target_kind: ScheduleTargetKind,
    action_id: Option<&str>,
    worker_id: Option<&str>,
    http_url: Option<&str>,
    ai_config: Option<&AiHandlerConfig>,
) -> Result<(
    Option<String>,
    Option<String>,
    Option<String>,
    Option<AiHandlerConfig>,
)> {
    match target_kind {
        ScheduleTargetKind::Action => {
            let aid = action_id
                .map(|s| s.trim().strip_prefix("actions/").unwrap_or(s.trim()))
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::invalid("action_id is required for schedule target_kind \"action\"")
                })?;
            ids::validate(aid)?;
            let action = get_action_conn(conn, aid)?;
            if action.scope == ActionScope::Record {
                return Err(Error::invalid(
                    "schedules cannot directly target record-scoped actions; use a collection or global action",
                ));
            }
            Ok((Some(action.id), None, None, None))
        }
        ScheduleTargetKind::Worker => {
            let (wid, _, _) =
                validate_transport_fields(conn, TransportKind::Pull, worker_id, None, None)?;
            Ok((None, wid, None, None))
        }
        ScheduleTargetKind::Http => {
            let (_, url, _) =
                validate_transport_fields(conn, TransportKind::Http, None, http_url, None)?;
            Ok((None, None, url, None))
        }
        ScheduleTargetKind::Ai => {
            let (_, _, cfg) =
                validate_transport_fields(conn, TransportKind::Ai, None, None, ai_config)?;
            Ok((None, None, None, cfg))
        }
    }
}

fn enqueue_schedule_invocation_on_tx(
    tx: &Connection,
    sched: &Schedule,
    actor: &ActorContext,
    now: &str,
    manual: bool,
) -> Result<Invocation> {
    let inv_id = ids::generate("inv");
    match sched.target_kind {
        ScheduleTargetKind::Action => {
            let aid = sched.action_id.as_deref().ok_or_else(|| {
                Error::Internal(format!("{} missing action_id", sched.path))
            })?;
            let action = get_action_conn(tx, aid)?;
            if !action.enabled {
                return Err(Error::FailedPrecondition(format!(
                    "{} is disabled",
                    action.path
                )));
            }
            let payload = json!({
                "invocation_id": inv_id,
                "kind": "action",
                "schedule": sched.path,
                "cron_expr": sched.cron_expr,
                "manual_trigger": manual,
                "scheduled_time": now,
                "action": action.path,
                "action_name": action.name,
                "scope": action.scope.as_str(),
                "collection": action.collection,
                "record_id": Value::Null,
                "record": Value::Null,
                "input": sched.input,
                "actor": actor.to_cel_value(),
                "trigger_depth": actor.trigger_depth,
                "origin_hook": sched.path,
            });
            let payload_s = serde_json::to_string(&payload)
                .map_err(|e| Error::Internal(format!("can't serialize schedule payload: {e}")))?;
            tx.execute(
                "INSERT INTO invocations (
                    id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                    status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                    collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                    result_json, error_json, duration_ms, create_time, update_time, complete_time
                 ) VALUES (
                    ?1, 'schedule', 'async', 'action', ?2, ?3, ?4, NULL,
                    'pending', 0, ?5, ?6, NULL, NULL,
                    ?7, NULL, ?8, ?9, ?10, ?11,
                    NULL, NULL, NULL, ?6, ?6, NULL
                 )",
                params![
                    inv_id,
                    action.id,
                    action.transport.as_str(),
                    action.worker_id,
                    action.max_attempts.max(sched.max_attempts),
                    now,
                    action.collection,
                    actor.path,
                    actor.trigger_depth as i64,
                    sched.path,
                    payload_s,
                ],
            )?;
            get_invocation_conn(tx, &inv_id)
        }
        ScheduleTargetKind::Worker | ScheduleTargetKind::Http | ScheduleTargetKind::Ai => {
            let transport = match sched.target_kind {
                ScheduleTargetKind::Worker => TransportKind::Pull,
                ScheduleTargetKind::Http => TransportKind::Http,
                ScheduleTargetKind::Ai => TransportKind::Ai,
                ScheduleTargetKind::Action => unreachable!(),
            };
            let payload = json!({
                "invocation_id": inv_id,
                "kind": "schedule",
                "schedule": sched.path,
                "schedule_id": sched.id,
                "cron_expr": sched.cron_expr,
                "manual_trigger": manual,
                "scheduled_time": now,
                "input": sched.input,
                "actor": actor.to_cel_value(),
                "trigger_depth": actor.trigger_depth,
                "origin_hook": sched.path,
            });
            let payload_s = serde_json::to_string(&payload)
                .map_err(|e| Error::Internal(format!("can't serialize schedule payload: {e}")))?;
            tx.execute(
                "INSERT INTO invocations (
                    id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                    status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                    collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                    result_json, error_json, duration_ms, create_time, update_time, complete_time
                 ) VALUES (
                    ?1, 'schedule', 'async', 'schedule', ?2, ?3, ?4, NULL,
                    'pending', 0, ?5, ?6, NULL, NULL,
                    NULL, NULL, ?7, ?8, ?9, ?10,
                    NULL, NULL, NULL, ?6, ?6, NULL
                 )",
                params![
                    inv_id,
                    sched.id,
                    transport.as_str(),
                    sched.worker_id,
                    sched.max_attempts,
                    now,
                    actor.path,
                    actor.trigger_depth as i64,
                    sched.path,
                    payload_s,
                ],
            )?;
            get_invocation_conn(tx, &inv_id)
        }
    }
}

impl Store {
    // ── Workers ─────────────────────────────────────────────────────────────

    pub fn create_worker(&self, input: CreateWorkerInput) -> Result<CreatedWorker> {
        let id = match input.id {
            Some(ref raw) if !raw.trim().is_empty() => normalize_worker_id(raw)?,
            _ => ids::generate("wk"),
        };
        let meta = input.metadata.unwrap_or_else(|| json!({}));
        if !meta.is_object() {
            return Err(Error::invalid("metadata must be a JSON object"));
        }
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM workers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!(
                "workers/{id} already exists"
            )));
        }
        tx.execute(
            "INSERT INTO workers (id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time)
             VALUES (?1, ?2, ?3, 0, NULL, ?4, ?5, ?5)",
            params![
                id,
                input.display_name.trim(),
                input.description.trim(),
                meta.to_string(),
                now
            ],
        )?;
        let issued = issue_with_constraints(
            &tx,
            "worker",
            &format!("workers/{id}"),
            None,
            None,
            None,
            None,
            None,
        )?;
        let cutoff = timefmt::after(-WORKER_ONLINE_WINDOW_SECS);
        let worker = tx.query_row(
            "SELECT id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time
             FROM workers WHERE id = ?1",
            params![id],
            |r| worker_from_row(r, &cutoff),
        )?;
        tx.commit()?;
        Ok(CreatedWorker {
            worker,
            token: issued.token,
        })
    }

    pub fn get_worker(&self, id: &str) -> Result<Worker> {
        let id = normalize_worker_id(id)?;
        let cutoff = timefmt::after(-WORKER_ONLINE_WINDOW_SECS);
        self.conn()
            .query_row(
                "SELECT id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time
                 FROM workers WHERE id = ?1",
                params![id],
                |r| worker_from_row(r, &cutoff),
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("workers/{id} not found")))
    }

    pub fn list_workers(&self) -> Result<Vec<Worker>> {
        let cutoff = timefmt::after(-WORKER_ONLINE_WINDOW_SECS);
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time
             FROM workers ORDER BY create_time ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| worker_from_row(r, &cutoff))?;
        rows.collect::<std::result::Result<_, _>>()
    }

    pub fn update_worker(&self, id: &str, patch: UpdateWorkerInput) -> Result<Worker> {
        let id = normalize_worker_id(id)?;
        let mut cur = self.get_worker(&id)?;
        if let Some(dn) = patch.display_name {
            cur.display_name = dn.trim().to_string();
        }
        if let Some(desc) = patch.description {
            cur.description = desc.trim().to_string();
        }
        if let Some(dis) = patch.disabled {
            cur.disabled = dis;
        }
        if let Some(meta) = patch.metadata {
            if !meta.is_object() {
                return Err(Error::invalid("metadata must be a JSON object"));
            }
            cur.metadata = meta;
        }
        let now = timefmt::now();
        self.conn().execute(
            "UPDATE workers
             SET display_name = ?2, description = ?3, disabled = ?4, metadata_json = ?5, update_time = ?6
             WHERE id = ?1",
            params![
                id,
                cur.display_name,
                cur.description,
                if cur.disabled { 1 } else { 0 },
                cur.metadata.to_string(),
                now
            ],
        )?;
        self.get_worker(&id)
    }

    pub fn delete_worker(&self, id: &str) -> Result<()> {
        let id = normalize_worker_id(id)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let hook_refs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM hooks WHERE worker_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let action_refs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM actions WHERE worker_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let schedule_refs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM schedules WHERE worker_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        if hook_refs > 0 || action_refs > 0 || schedule_refs > 0 {
            return Err(Error::FailedPrecondition(format!(
                "workers/{id} is still referenced by {hook_refs} hook(s), {action_refs} action(s), and {schedule_refs} schedule(s)"
            )));
        }
        let n = tx.execute("DELETE FROM workers WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("workers/{id} not found")));
        }
        tx.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal = ?1 AND kind = 'worker' AND revoke_time IS NULL",
            params![format!("workers/{id}"), timefmt::now()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Revokes existing tokens for `workers/{id}` and issues a fresh one-time `hbw_` token.
    pub fn rotate_worker_token(&self, id: &str) -> Result<CreatedWorker> {
        let id = normalize_worker_id(id)?;
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM workers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(Error::NotFound(format!("workers/{id} not found")));
        }
        let principal = format!("workers/{id}");
        tx.execute(
            "UPDATE tokens SET revoke_time = ?2 WHERE principal = ?1 AND kind = 'worker' AND revoke_time IS NULL",
            params![principal, now],
        )?;
        let issued =
            issue_with_constraints(&tx, "worker", &principal, None, None, None, None, None)?;
        let cutoff = timefmt::after(-WORKER_ONLINE_WINDOW_SECS);
        let worker = tx.query_row(
            "SELECT id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time
             FROM workers WHERE id = ?1",
            params![id],
            |r| worker_from_row(r, &cutoff),
        )?;
        tx.commit()?;
        Ok(CreatedWorker {
            worker,
            token: issued.token,
        })
    }

    /// Authenticates a Pull Worker bearer token (`hbw_...`). Rejects disabled workers and non-worker tokens.
    pub fn authenticate_worker(&self, token: &str) -> Result<Worker> {
        let unauth = || Error::Unauthenticated("invalid worker token".into());
        let conn = self.conn();
        let row: Option<(String, String, Option<String>)> = conn
            .query_row(
                "SELECT id, principal, expire_time FROM tokens
                 WHERE hash = ?1 AND kind = 'worker' AND revoke_time IS NULL",
                params![hash_secret(token)],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (tok_id, principal, expire_time) = row.ok_or_else(unauth)?;
        let now = timefmt::now();
        if expire_time.as_deref().is_some_and(|t| t <= now.as_str()) {
            return Err(unauth());
        }
        let worker_id = principal.strip_prefix("workers/").ok_or_else(unauth)?;
        let cutoff = timefmt::after(-WORKER_ONLINE_WINDOW_SECS);
        let worker = conn
            .query_row(
                "SELECT id, display_name, description, disabled, last_heartbeat_time, metadata_json, create_time, update_time
                 FROM workers WHERE id = ?1",
                params![worker_id],
                |r| worker_from_row(r, &cutoff),
            )
            .optional()?
            .ok_or_else(unauth)?;
        if worker.disabled {
            return Err(Error::PermissionDenied(format!(
                "workers/{} is disabled",
                worker.id
            )));
        }
        conn.execute(
            "UPDATE tokens SET last_used_time = ?2 WHERE id = ?1",
            params![tok_id, now],
        )?;
        Ok(worker)
    }

    /// Updates `last_heartbeat_time` (and optional metadata) for an online worker.
    pub fn touch_worker_heartbeat(
        &self,
        worker_id: &str,
        metadata: Option<&Value>,
    ) -> Result<Worker> {
        let id = normalize_worker_id(worker_id)?;
        let now = timefmt::now();
        let conn = self.conn();
        let n = if let Some(meta) = metadata {
            if !meta.is_object() {
                return Err(Error::invalid("metadata must be a JSON object"));
            }
            conn.execute(
                "UPDATE workers SET last_heartbeat_time = ?2, metadata_json = ?3, update_time = ?2 WHERE id = ?1",
                params![id, now, meta.to_string()],
            )?
        } else {
            conn.execute(
                "UPDATE workers SET last_heartbeat_time = ?2 WHERE id = ?1",
                params![id, now],
            )?
        };
        if n == 0 {
            return Err(Error::NotFound(format!("workers/{id} not found")));
        }
        drop(conn);
        self.get_worker(&id)
    }

    // ── Hooks ───────────────────────────────────────────────────────────────

    pub fn create_hook(&self, input: CreateHookInput) -> Result<Hook> {
        let id = match input.id {
            Some(ref raw) if !raw.trim().is_empty() => {
                let s = raw.trim().strip_prefix("hooks/").unwrap_or(raw.trim());
                ids::validate(s)?;
                s.to_string()
            }
            _ => ids::generate("hk"),
        };
        let collection = input.collection.trim().to_string();
        if input.event.is_auth_event() {
            if collection != "auth" {
                return Err(Error::invalid(format!(
                    "{} hooks must target collection \"auth\"",
                    input.event.as_str()
                )));
            }
            if input.transport == TransportKind::Ai {
                return Err(Error::invalid(format!(
                    "{} hooks cannot use transport \"ai\" because payloads contain sensitive one-time tokens",
                    input.event.as_str()
                )));
            }
        } else if collection == "auth" {
            return Err(Error::invalid(
                "collection \"auth\" only supports auth_* lifecycle hook events",
            ));
        } else if input.event.is_proposal_event() {
            if collection != "proposals" && collection != "*" {
                return Err(Error::invalid(format!(
                    "{} hooks must target collection \"proposals\" or \"*\"",
                    input.event.as_str()
                )));
            }
        } else if collection == "*" {
            if input.event.is_before() {
                return Err(Error::invalid(
                    "wildcard collection \"*\" is only supported on after_* hooks",
                ));
            }
        } else {
            validate_automation_collection(&collection)?;
        }
        if let Some(ref cel) = input.filter_cel {
            let trimmed = cel.trim();
            if !trimmed.is_empty() {
                validate_policy_expr(trimmed, input.event.record_verb())?;
            }
        }
        let default_timeout = if input.event.is_before() {
            DEFAULT_BEFORE_TIMEOUT_MS
        } else {
            DEFAULT_AFTER_TIMEOUT_MS
        };
        let timeout_ms = validate_timeout(
            input.timeout_ms.unwrap_or(default_timeout),
            input.event.is_before(),
        )?;
        let max_attempts = validate_max_attempts(input.max_attempts)?;
        let now = timefmt::now();

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row("SELECT 1 FROM hooks WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!("hooks/{id} already exists")));
        }
        let (worker_id, http_url, ai_config) = validate_transport_fields(
            &tx,
            input.transport,
            input.worker_id.as_deref(),
            input.http_url.as_deref(),
            input.ai_config.as_ref(),
        )?;
        let ai_config_json = ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;
        let filter_cel = input
            .filter_cel
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        tx.execute(
            "INSERT INTO hooks (
                id, display_name, description, collection, event, priority, enabled, filter_cel,
                transport, worker_id, http_url, http_headers_json, ai_config_json, timeout_ms,
                failure_policy, max_attempts, recheck_on_approval, token_mode, token_scopes_json,
                allow_self_trigger, mutates_fields_json, can_require_proposal, create_time, update_time
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14,
                ?15, ?16, ?17, ?18, ?19,
                ?20, ?21, ?22, ?23, ?23
             )",
            params![
                id,
                input.display_name.trim(),
                input.description.trim(),
                collection,
                input.event.as_str(),
                input.priority,
                if input.enabled { 1 } else { 0 },
                filter_cel,
                input.transport.as_str(),
                worker_id,
                http_url,
                serde_json::to_string(&input.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                timeout_ms,
                input.failure_policy.as_str(),
                max_attempts,
                if input.recheck_on_approval { 1 } else { 0 },
                input.token_mode.as_str(),
                serde_json::to_string(&input.token_scopes).unwrap_or_else(|_| "[]".into()),
                if input.allow_self_trigger { 1 } else { 0 },
                serde_json::to_string(&input.mutates_fields).unwrap_or_else(|_| "[]".into()),
                if input.can_require_proposal { 1 } else { 0 },
                now,
            ],
        )?;
        if input.transport == TransportKind::Http {
            if let Some(ref secret) = input.http_secret {
                set_secret_on_tx(&tx, "hook", &id, Some(secret), &now)?;
            }
        }
        let hook = get_hook_conn(&tx, &id)?;
        tx.commit()?;
        Ok(hook)
    }

    pub fn get_hook(&self, id: &str) -> Result<Hook> {
        let id = id.trim().strip_prefix("hooks/").unwrap_or(id.trim());
        get_hook_conn(&self.conn(), id)
    }

    pub fn list_hooks(&self, collection: Option<&str>, event: Option<HookEvent>) -> Result<Vec<Hook>> {
        let conn = self.conn();
        let mut sql = String::from(HOOK_SELECT);
        let mut clauses: Vec<&str> = Vec::new();
        let mut params_vec: Vec<SqlValue> = Vec::new();
        if let Some(c) = collection {
            clauses.push("h.collection = ?");
            params_vec.push(SqlValue::Text(c.to_string()));
        }
        if let Some(ev) = event {
            clauses.push("h.event = ?");
            params_vec.push(SqlValue::Text(ev.as_str().to_string()));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY h.collection ASC, h.event ASC, h.priority ASC, h.id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(params_vec), hook_from_row)?;
        rows.collect::<std::result::Result<_, _>>()
    }

    pub fn update_hook(&self, id: &str, patch: UpdateHookInput) -> Result<Hook> {
        let id = id.trim().strip_prefix("hooks/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut cur = get_hook_conn(&tx, id)?;

        if let Some(v) = patch.display_name {
            cur.display_name = v.trim().to_string();
        }
        if let Some(v) = patch.description {
            cur.description = v.trim().to_string();
        }
        if let Some(v) = patch.priority {
            cur.priority = v;
        }
        if let Some(v) = patch.enabled {
            cur.enabled = v;
        }
        if let Some(opt_cel) = patch.filter_cel {
            let cleaned = opt_cel.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if let Some(ref c) = cleaned {
                validate_policy_expr(c, cur.event.record_verb())?;
            }
            cur.filter_cel = cleaned;
        }
        if let Some(t) = patch.transport {
            cur.transport = t;
        }
        if cur.event.is_auth_event() && cur.transport == TransportKind::Ai {
            return Err(Error::invalid(format!(
                "{} hooks cannot use transport \"ai\" because payloads contain sensitive one-time tokens",
                cur.event.as_str()
            )));
        }
        if let Some(w) = patch.worker_id {
            cur.worker_id = w;
        }
        if let Some(u) = patch.http_url {
            cur.http_url = u;
        }
        if let Some(ai) = patch.ai_config {
            cur.ai_config = ai;
        }
        let (worker_id, http_url, ai_config) = validate_transport_fields(
            &tx,
            cur.transport,
            cur.worker_id.as_deref(),
            cur.http_url.as_deref(),
            cur.ai_config.as_ref(),
        )?;
        cur.worker_id = worker_id;
        cur.http_url = http_url;
        cur.ai_config = ai_config;

        if let Some(h) = patch.http_headers {
            cur.http_headers = h;
        }
        if let Some(t) = patch.timeout_ms {
            cur.timeout_ms = validate_timeout(t, cur.event.is_before())?;
        }
        if let Some(fp) = patch.failure_policy {
            cur.failure_policy = fp;
        }
        if let Some(m) = patch.max_attempts {
            cur.max_attempts = validate_max_attempts(m)?;
        }
        if let Some(r) = patch.recheck_on_approval {
            cur.recheck_on_approval = r;
        }
        if let Some(tm) = patch.token_mode {
            cur.token_mode = tm;
        }
        if let Some(sc) = patch.token_scopes {
            cur.token_scopes = sc;
        }
        if let Some(a) = patch.allow_self_trigger {
            cur.allow_self_trigger = a;
        }
        if let Some(mf) = patch.mutates_fields {
            cur.mutates_fields = mf;
        }
        if let Some(crp) = patch.can_require_proposal {
            cur.can_require_proposal = crp;
        }

        let ai_config_json = cur
            .ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;

        let now = timefmt::now();
        tx.execute(
            "UPDATE hooks SET
                display_name = ?2, description = ?3, priority = ?4, enabled = ?5, filter_cel = ?6,
                transport = ?7, worker_id = ?8, http_url = ?9, http_headers_json = ?10,
                ai_config_json = ?11, timeout_ms = ?12, failure_policy = ?13, max_attempts = ?14,
                recheck_on_approval = ?15, token_mode = ?16, token_scopes_json = ?17,
                allow_self_trigger = ?18, mutates_fields_json = ?19, can_require_proposal = ?20,
                update_time = ?21
             WHERE id = ?1",
            params![
                id,
                cur.display_name,
                cur.description,
                cur.priority,
                if cur.enabled { 1 } else { 0 },
                cur.filter_cel,
                cur.transport.as_str(),
                cur.worker_id,
                cur.http_url,
                serde_json::to_string(&cur.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                cur.timeout_ms,
                cur.failure_policy.as_str(),
                cur.max_attempts,
                if cur.recheck_on_approval { 1 } else { 0 },
                cur.token_mode.as_str(),
                serde_json::to_string(&cur.token_scopes).unwrap_or_else(|_| "[]".into()),
                if cur.allow_self_trigger { 1 } else { 0 },
                serde_json::to_string(&cur.mutates_fields).unwrap_or_else(|_| "[]".into()),
                if cur.can_require_proposal { 1 } else { 0 },
                now,
            ],
        )?;
        if let Some(opt_secret) = patch.http_secret {
            set_secret_on_tx(&tx, "hook", id, opt_secret.as_deref(), &now)?;
        }
        let updated = get_hook_conn(&tx, id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn delete_hook(&self, id: &str) -> Result<()> {
        let id = id.trim().strip_prefix("hooks/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute("DELETE FROM hooks WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("hooks/{id} not found")));
        }
        tx.execute(
            "DELETE FROM hook_secrets WHERE target_kind = 'hook' AND target_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Enabled hooks attached to `collection` (plus wildcard `after_*` hooks), ordered deterministically.
    pub fn hooks_for_collection(&self, collection: &str) -> Result<Vec<Hook>> {
        let conn = self.conn();
        let sql = format!(
            "{HOOK_SELECT}
             WHERE h.enabled = 1 AND (h.collection = ?1 OR h.collection = '*')
             ORDER BY h.event ASC, h.priority ASC, h.id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![collection], hook_from_row)?;
        rows.collect::<std::result::Result<_, _>>()
    }

    pub fn hook_summaries_for_collection(&self, collection: &str) -> Result<Vec<HookSummary>> {
        Ok(self
            .hooks_for_collection(collection)?
            .into_iter()
            .map(|h| h.summary())
            .collect())
    }

    /// Returns enabled `before_*` hooks for `(collection, event)` after applying loop suppression.
    pub fn matching_before_hooks(
        &self,
        collection: &str,
        event: HookEvent,
        origin_hook: Option<&str>,
    ) -> Result<Vec<Hook>> {
        if !event.is_before() {
            return Ok(Vec::new());
        }
        let conn = self.conn();
        let sql = format!(
            "{HOOK_SELECT}
             WHERE h.enabled = 1 AND h.collection = ?1 AND h.event = ?2
             ORDER BY h.priority ASC, h.id ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![collection, event.as_str()], hook_from_row)?;
        let hooks: Vec<Hook> = rows.collect::<std::result::Result<_, _>>()?;
        Ok(hooks
            .into_iter()
            .filter(|h| {
                h.allow_self_trigger
                    || origin_hook.is_none_or(|orig| orig != format!("hooks/{}", h.id))
            })
            .collect())
    }

    /// Returns the raw HMAC signing secret for an HTTP hook or action (server-internal only).
    pub fn hook_signing_secret(&self, target_kind: &str, target_id: &str) -> Result<Option<String>> {
        self.conn()
            .query_row(
                "SELECT signing_secret FROM hook_secrets WHERE target_kind = ?1 AND target_id = ?2",
                params![target_kind, target_id],
                |r| r.get(0),
            )
            .optional()
    }

    // ── Actions ─────────────────────────────────────────────────────────────

    pub fn create_action(&self, input: CreateActionInput) -> Result<Action> {
        let name = input.name.trim().to_string();
        ids::validate(&name)?;
        let collection = match input.scope {
            ActionScope::Global => {
                if input.collection.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    return Err(Error::invalid(
                        "collection must be omitted for scope \"global\"",
                    ));
                }
                None
            }
            ActionScope::Collection | ActionScope::Record => {
                let c = input
                    .collection
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        Error::invalid(format!(
                            "collection is required for scope \"{}\"",
                            input.scope.as_str()
                        ))
                    })?;
                validate_automation_collection(c)?;
                Some(c.to_string())
            }
        };
        let id = match input.id {
            Some(ref raw) if !raw.trim().is_empty() => {
                let s = raw.trim().strip_prefix("actions/").unwrap_or(raw.trim());
                ids::validate(s)?;
                s.to_string()
            }
            _ => match &collection {
                Some(c) => {
                    let slug = c.replace(['/', '_'], "-");
                    let candidate = format!("{slug}-{name}");
                    if ids::validate(&candidate).is_ok() {
                        candidate
                    } else {
                        ids::generate("ac")
                    }
                }
                None => name.clone(),
            },
        };

        let input_schema = input
            .input_schema
            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
        let output_schema = input
            .output_schema
            .unwrap_or_else(|| json!({"type": "object"}));
        validate_schema_object(&input_schema, "input_schema")?;
        validate_schema_object(&output_schema, "output_schema")?;

        let allow_cel = input.allow_cel.trim().to_string();
        if allow_cel.is_empty() {
            return Err(Error::invalid("allow_cel must not be empty"));
        }
        validate_policy_expr(&allow_cel, RecordVerb::Update)?;
        let req_prop_cel = input
            .require_proposal_cel
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if let Some(ref cel) = req_prop_cel {
            validate_policy_expr(cel, RecordVerb::Update)?;
        }

        let timeout_ms = validate_timeout(
            input.timeout_ms.unwrap_or(DEFAULT_ACTION_TIMEOUT_MS),
            false,
        )?;
        let max_attempts = validate_max_attempts(input.max_attempts)?;
        let now = timefmt::now();

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row("SELECT 1 FROM actions WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!("actions/{id} already exists")));
        }
        let dup_name: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM actions
                 WHERE scope = ?1 AND COALESCE(collection, '') = COALESCE(?2, '') AND name = ?3",
                params![input.scope.as_str(), collection, name],
                |r| r.get(0),
            )
            .optional()?;
        if dup_name.is_some() {
            return Err(Error::AlreadyExists(format!(
                "action \"{name}\" already exists for this scope/collection"
            )));
        }

        let (worker_id, http_url, ai_config) = validate_transport_fields(
            &tx,
            input.transport,
            input.worker_id.as_deref(),
            input.http_url.as_deref(),
            input.ai_config.as_ref(),
        )?;
        let ai_config_json = ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;

        tx.execute(
            "INSERT INTO actions (
                id, name, scope, collection, display_name, description, enabled, execution_mode,
                input_schema_json, output_schema_json, transport, worker_id, http_url,
                http_headers_json, ai_config_json, timeout_ms, max_attempts, allow_cel,
                require_proposal_cel, expose_mcp, token_mode, token_scopes_json, create_time, update_time
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17, ?18,
                ?19, ?20, ?21, ?22, ?23, ?23
             )",
            params![
                id,
                name,
                input.scope.as_str(),
                collection,
                input.display_name.trim(),
                input.description.trim(),
                if input.enabled { 1 } else { 0 },
                input.execution_mode.as_str(),
                input_schema.to_string(),
                output_schema.to_string(),
                input.transport.as_str(),
                worker_id,
                http_url,
                serde_json::to_string(&input.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                timeout_ms,
                max_attempts,
                allow_cel,
                req_prop_cel,
                if input.expose_mcp { 1 } else { 0 },
                input.token_mode.as_str(),
                serde_json::to_string(&input.token_scopes).unwrap_or_else(|_| "[]".into()),
                now,
            ],
        )?;
        if input.transport == TransportKind::Http {
            if let Some(ref secret) = input.http_secret {
                set_secret_on_tx(&tx, "action", &id, Some(secret), &now)?;
            }
        }
        let action = get_action_conn(&tx, &id)?;
        tx.commit()?;
        Ok(action)
    }

    pub fn get_action(&self, id: &str) -> Result<Action> {
        let id = id.trim().strip_prefix("actions/").unwrap_or(id.trim());
        get_action_conn(&self.conn(), id)
    }

    pub fn find_action(
        &self,
        scope: ActionScope,
        collection: Option<&str>,
        name: &str,
    ) -> Result<Action> {
        let sql = format!(
            "{ACTION_SELECT}
             WHERE a.scope = ?1 AND COALESCE(a.collection, '') = COALESCE(?2, '') AND a.name = ?3"
        );
        self.conn()
            .query_row(
                &sql,
                params![scope.as_str(), collection, name],
                action_from_row,
            )
            .optional()?
            .ok_or_else(|| Error::NotFound(format!("action \"{name}\" not found")))
    }

    pub fn list_actions(&self, collection: Option<&str>) -> Result<Vec<Action>> {
        let conn = self.conn();
        let (sql, param): (String, Option<String>) = match collection {
            Some(c) => (
                format!(
                    "{ACTION_SELECT} WHERE a.collection = ?1 ORDER BY a.scope ASC, a.name ASC"
                ),
                Some(c.to_string()),
            ),
            None => (
                format!(
                    "{ACTION_SELECT} ORDER BY COALESCE(a.collection, ''), a.scope ASC, a.name ASC"
                ),
                None,
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = match param {
            Some(c) => stmt
                .query_map(params![c], action_from_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?,
            None => stmt
                .query_map([], action_from_row)?
                .collect::<std::result::Result<Vec<_>, _>>()?,
        };
        Ok(rows)
    }

    pub fn list_mcp_actions(&self) -> Result<Vec<Action>> {
        let conn = self.conn();
        let sql = format!(
            "{ACTION_SELECT}
             WHERE a.enabled = 1 AND a.expose_mcp = 1
             ORDER BY COALESCE(a.collection, ''), a.scope ASC, a.name ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], action_from_row)?;
        rows.collect::<std::result::Result<_, _>>()
    }

    pub fn action_summaries_for_collection(&self, collection: &str) -> Result<Vec<ActionSummary>> {
        Ok(self
            .list_actions(Some(collection))?
            .into_iter()
            .filter(|a| a.enabled)
            .map(|a| a.summary())
            .collect())
    }

    pub fn update_action(&self, id: &str, patch: UpdateActionInput) -> Result<Action> {
        let id = id.trim().strip_prefix("actions/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut cur = get_action_conn(&tx, id)?;

        if let Some(v) = patch.display_name {
            cur.display_name = v.trim().to_string();
        }
        if let Some(v) = patch.description {
            cur.description = v.trim().to_string();
        }
        if let Some(v) = patch.enabled {
            cur.enabled = v;
        }
        if let Some(v) = patch.execution_mode {
            cur.execution_mode = v;
        }
        if let Some(s) = patch.input_schema {
            validate_schema_object(&s, "input_schema")?;
            cur.input_schema = s;
        }
        if let Some(s) = patch.output_schema {
            validate_schema_object(&s, "output_schema")?;
            cur.output_schema = s;
        }
        if let Some(t) = patch.transport {
            cur.transport = t;
        }
        if let Some(w) = patch.worker_id {
            cur.worker_id = w;
        }
        if let Some(u) = patch.http_url {
            cur.http_url = u;
        }
        if let Some(ai) = patch.ai_config {
            cur.ai_config = ai;
        }
        let (worker_id, http_url, ai_config) = validate_transport_fields(
            &tx,
            cur.transport,
            cur.worker_id.as_deref(),
            cur.http_url.as_deref(),
            cur.ai_config.as_ref(),
        )?;
        cur.worker_id = worker_id;
        cur.http_url = http_url;
        cur.ai_config = ai_config;

        if let Some(h) = patch.http_headers {
            cur.http_headers = h;
        }
        if let Some(t) = patch.timeout_ms {
            cur.timeout_ms = validate_timeout(t, false)?;
        }
        if let Some(m) = patch.max_attempts {
            cur.max_attempts = validate_max_attempts(m)?;
        }
        if let Some(c) = patch.allow_cel {
            let trimmed = c.trim().to_string();
            if trimmed.is_empty() {
                return Err(Error::invalid("allow_cel must not be empty"));
            }
            validate_policy_expr(&trimmed, RecordVerb::Update)?;
            cur.allow_cel = trimmed;
        }
        if let Some(opt_c) = patch.require_proposal_cel {
            let cleaned = opt_c.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
            if let Some(ref cel) = cleaned {
                validate_policy_expr(cel, RecordVerb::Update)?;
            }
            cur.require_proposal_cel = cleaned;
        }
        if let Some(v) = patch.expose_mcp {
            cur.expose_mcp = v;
        }
        if let Some(tm) = patch.token_mode {
            cur.token_mode = tm;
        }
        if let Some(sc) = patch.token_scopes {
            cur.token_scopes = sc;
        }

        let ai_config_json = cur
            .ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;

        let now = timefmt::now();
        tx.execute(
            "UPDATE actions SET
                display_name = ?2, description = ?3, enabled = ?4, execution_mode = ?5,
                input_schema_json = ?6, output_schema_json = ?7, transport = ?8, worker_id = ?9,
                http_url = ?10, http_headers_json = ?11, ai_config_json = ?12, timeout_ms = ?13,
                max_attempts = ?14, allow_cel = ?15, require_proposal_cel = ?16, expose_mcp = ?17,
                token_mode = ?18, token_scopes_json = ?19, update_time = ?20
             WHERE id = ?1",
            params![
                id,
                cur.display_name,
                cur.description,
                if cur.enabled { 1 } else { 0 },
                cur.execution_mode.as_str(),
                cur.input_schema.to_string(),
                cur.output_schema.to_string(),
                cur.transport.as_str(),
                cur.worker_id,
                cur.http_url,
                serde_json::to_string(&cur.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                cur.timeout_ms,
                cur.max_attempts,
                cur.allow_cel,
                cur.require_proposal_cel,
                if cur.expose_mcp { 1 } else { 0 },
                cur.token_mode.as_str(),
                serde_json::to_string(&cur.token_scopes).unwrap_or_else(|_| "[]".into()),
                now,
            ],
        )?;
        if let Some(opt_secret) = patch.http_secret {
            set_secret_on_tx(&tx, "action", id, opt_secret.as_deref(), &now)?;
        }
        let updated = get_action_conn(&tx, id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn delete_action(&self, id: &str) -> Result<()> {
        let id = id.trim().strip_prefix("actions/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let schedule_refs: i64 = tx.query_row(
            "SELECT COUNT(*) FROM schedules WHERE action_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        if schedule_refs > 0 {
            return Err(Error::FailedPrecondition(format!(
                "actions/{id} is still referenced by {schedule_refs} schedule(s)"
            )));
        }
        let n = tx.execute("DELETE FROM actions WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("actions/{id} not found")));
        }
        tx.execute(
            "DELETE FROM hook_secrets WHERE target_kind = 'action' AND target_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ── Schedules ───────────────────────────────────────────────────────────

    pub fn create_schedule(&self, input: CreateScheduleInput) -> Result<Schedule> {
        let id = match input.id {
            Some(ref raw) if !raw.trim().is_empty() => {
                let s = raw.trim().strip_prefix("schedules/").unwrap_or(raw.trim());
                ids::validate(s)?;
                s.to_string()
            }
            _ => ids::generate("sc"),
        };
        let cron_expr = input.cron_expr.trim().to_string();
        let next_run = next_cron_time(&cron_expr, Utc::now())?;
        let timezone = {
            let tz = input.timezone.trim();
            if tz.is_empty() {
                "UTC".to_string()
            } else {
                tz.to_string()
            }
        };
        let input_val = input.input.unwrap_or_else(|| json!({}));
        if !input_val.is_object() {
            return Err(Error::invalid("schedule input must be a JSON object"));
        }
        let timeout_ms = validate_timeout(
            input.timeout_ms.unwrap_or(DEFAULT_AFTER_TIMEOUT_MS),
            false,
        )?;
        let max_attempts = validate_max_attempts(input.max_attempts)?;
        let now = timefmt::now();

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let exists: Option<i64> = tx
            .query_row("SELECT 1 FROM schedules WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if exists.is_some() {
            return Err(Error::AlreadyExists(format!(
                "schedules/{id} already exists"
            )));
        }

        let (action_id, worker_id, http_url, ai_config) = validate_schedule_target(
            &tx,
            input.target_kind,
            input.action_id.as_deref(),
            input.worker_id.as_deref(),
            input.http_url.as_deref(),
            input.ai_config.as_ref(),
        )?;
        let ai_config_json = ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;

        let next_run_opt = input.enabled.then_some(next_run);
        tx.execute(
            "INSERT INTO schedules (
                id, display_name, description, cron_expr, timezone, enabled,
                target_kind, action_id, worker_id, http_url, http_headers_json,
                ai_config_json, input_json, timeout_ms, max_attempts, token_mode,
                token_scopes_json, last_run_time, next_run_time, create_time, update_time
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15, ?16,
                ?17, NULL, ?18, ?19, ?19
             )",
            params![
                id,
                input.display_name.trim(),
                input.description.trim(),
                cron_expr,
                timezone,
                if input.enabled { 1 } else { 0 },
                input.target_kind.as_str(),
                action_id,
                worker_id,
                http_url,
                serde_json::to_string(&input.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                input_val.to_string(),
                timeout_ms,
                max_attempts,
                input.token_mode.as_str(),
                serde_json::to_string(&input.token_scopes).unwrap_or_else(|_| "[]".into()),
                next_run_opt,
                now,
            ],
        )?;
        if input.target_kind == ScheduleTargetKind::Http {
            if let Some(ref secret) = input.http_secret {
                set_secret_on_tx(&tx, "schedule", &id, Some(secret), &now)?;
            }
        }
        let sched = get_schedule_conn(&tx, &id)?;
        tx.commit()?;
        Ok(sched)
    }

    pub fn get_schedule(&self, id: &str) -> Result<Schedule> {
        let id = id.trim().strip_prefix("schedules/").unwrap_or(id.trim());
        get_schedule_conn(&self.conn(), id)
    }

    pub fn list_schedules(&self) -> Result<Vec<Schedule>> {
        let conn = self.conn();
        let sql = format!("{SCHEDULE_SELECT} ORDER BY sc.create_time ASC, sc.id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], schedule_from_row)?;
        rows.collect::<std::result::Result<_, _>>()
    }

    pub fn update_schedule(&self, id: &str, patch: UpdateScheduleInput) -> Result<Schedule> {
        let id = id.trim().strip_prefix("schedules/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut cur = get_schedule_conn(&tx, id)?;

        if let Some(v) = patch.display_name {
            cur.display_name = v.trim().to_string();
        }
        if let Some(v) = patch.description {
            cur.description = v.trim().to_string();
        }
        let mut recompute_next = false;
        if let Some(expr) = patch.cron_expr {
            let trimmed = expr.trim().to_string();
            validate_cron_expr(&trimmed)?;
            cur.cron_expr = trimmed;
            recompute_next = true;
        }
        if let Some(tz) = patch.timezone {
            let trimmed = tz.trim();
            cur.timezone = if trimmed.is_empty() {
                "UTC".into()
            } else {
                trimmed.to_string()
            };
        }
        if let Some(en) = patch.enabled {
            if en && !cur.enabled {
                recompute_next = true;
            }
            cur.enabled = en;
        }
        if let Some(tk) = patch.target_kind {
            cur.target_kind = tk;
        }
        if let Some(aid) = patch.action_id {
            cur.action_id = aid;
        }
        if let Some(wid) = patch.worker_id {
            cur.worker_id = wid;
        }
        if let Some(u) = patch.http_url {
            cur.http_url = u;
        }
        if let Some(ai) = patch.ai_config {
            cur.ai_config = ai;
        }
        let (action_id, worker_id, http_url, ai_config) = validate_schedule_target(
            &tx,
            cur.target_kind,
            cur.action_id.as_deref(),
            cur.worker_id.as_deref(),
            cur.http_url.as_deref(),
            cur.ai_config.as_ref(),
        )?;
        cur.action_id = action_id;
        cur.worker_id = worker_id;
        cur.http_url = http_url;
        cur.ai_config = ai_config;

        if let Some(h) = patch.http_headers {
            cur.http_headers = h;
        }
        if let Some(inp) = patch.input {
            if !inp.is_object() {
                return Err(Error::invalid("schedule input must be a JSON object"));
            }
            cur.input = inp;
        }
        if let Some(t) = patch.timeout_ms {
            cur.timeout_ms = validate_timeout(t, false)?;
        }
        if let Some(m) = patch.max_attempts {
            cur.max_attempts = validate_max_attempts(m)?;
        }
        if let Some(tm) = patch.token_mode {
            cur.token_mode = tm;
        }
        if let Some(sc) = patch.token_scopes {
            cur.token_scopes = sc;
        }
        if !cur.enabled {
            cur.next_run_time = None;
        } else if recompute_next || cur.next_run_time.is_none() {
            cur.next_run_time = Some(next_cron_time(&cur.cron_expr, Utc::now())?);
        }

        let ai_config_json = cur
            .ai_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| Error::Internal(format!("can't serialize ai_config: {e}")))?;

        let now = timefmt::now();
        tx.execute(
            "UPDATE schedules SET
                display_name = ?2, description = ?3, cron_expr = ?4, timezone = ?5, enabled = ?6,
                target_kind = ?7, action_id = ?8, worker_id = ?9, http_url = ?10,
                http_headers_json = ?11, ai_config_json = ?12, input_json = ?13, timeout_ms = ?14,
                max_attempts = ?15, token_mode = ?16, token_scopes_json = ?17, next_run_time = ?18,
                update_time = ?19
             WHERE id = ?1",
            params![
                id,
                cur.display_name,
                cur.description,
                cur.cron_expr,
                cur.timezone,
                if cur.enabled { 1 } else { 0 },
                cur.target_kind.as_str(),
                cur.action_id,
                cur.worker_id,
                cur.http_url,
                serde_json::to_string(&cur.http_headers).unwrap_or_else(|_| "{}".into()),
                ai_config_json,
                cur.input.to_string(),
                cur.timeout_ms,
                cur.max_attempts,
                cur.token_mode.as_str(),
                serde_json::to_string(&cur.token_scopes).unwrap_or_else(|_| "[]".into()),
                cur.next_run_time,
                now,
            ],
        )?;
        if let Some(opt_secret) = patch.http_secret {
            set_secret_on_tx(&tx, "schedule", id, opt_secret.as_deref(), &now)?;
        }
        let updated = get_schedule_conn(&tx, id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn delete_schedule(&self, id: &str) -> Result<()> {
        let id = id.trim().strip_prefix("schedules/").unwrap_or(id.trim());
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
        if n == 0 {
            return Err(Error::NotFound(format!("schedules/{id} not found")));
        }
        tx.execute(
            "DELETE FROM hook_secrets WHERE target_kind = 'schedule' AND target_id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Manually fires a schedule immediately and enqueues its outbox invocation.
    pub fn trigger_schedule(&self, id: &str, actor: &ActorContext) -> Result<Invocation> {
        let id = id.trim().strip_prefix("schedules/").unwrap_or(id.trim());
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let sched = get_schedule_conn(&tx, id)?;
        let inv = enqueue_schedule_invocation_on_tx(&tx, &sched, actor, &now, true)?;
        tx.execute(
            "UPDATE schedules SET last_run_time = ?2, update_time = ?2 WHERE id = ?1",
            params![sched.id, now],
        )?;
        tx.commit()?;
        drop(conn);
        self.notify_outbox_invocations(std::slice::from_ref(&inv));
        Ok(inv)
    }

    /// Atomically claims up to `limit` enabled schedules whose `next_run_time <= now`, advances
    /// their `next_run_time`, and enqueues durable outbox invocations.
    pub fn claim_due_schedules(&self, limit: usize) -> Result<Vec<Invocation>> {
        let max_items = limit.clamp(1, 32) as i64;
        let now_dt = Utc::now();
        let now = now_dt.format("%Y-%m-%dT%H:%M:%SZ").to_string();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let due_sql = format!(
            "{SCHEDULE_SELECT}
             WHERE sc.enabled = 1
               AND sc.next_run_time IS NOT NULL
               AND sc.next_run_time <= ?1
             ORDER BY sc.next_run_time ASC, sc.id ASC
             LIMIT ?2"
        );
        let due: Vec<Schedule> = {
            let mut stmt = tx.prepare(&due_sql)?;
            let rows = stmt.query_map(params![now, max_items], schedule_from_row)?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        if due.is_empty() {
            return Ok(Vec::new());
        }
        let mut created = Vec::with_capacity(due.len());
        for sched in due {
            let next_run = next_cron_time(&sched.cron_expr, now_dt)?;
            tx.execute(
                "UPDATE schedules SET last_run_time = ?2, next_run_time = ?3, update_time = ?2 WHERE id = ?1",
                params![sched.id, now, next_run],
            )?;
            let sched_principal = Principal::App {
                id: format!("schedule-{}", sched.id),
                scopes: sched.token_scopes.clone(),
                extensions: Vec::new(),
                user: None,
                granted: Vec::new(),
                cel_constraint: None,
            };
            let mut sys_actor = ActorContext::from_principal(&sched_principal, false)
                .with_hook_meta(Some(sched.path.clone()), 0);
            sys_actor.path = sched.path.clone();
            sys_actor.principal = sched.path.clone();
            if let Ok(inv) = enqueue_schedule_invocation_on_tx(&tx, &sched, &sys_actor, &now, false)
            {
                created.push(inv);
            }
        }
        tx.commit()?;
        drop(conn);
        if !created.is_empty() {
            self.notify_outbox_invocations(&created);
        }
        Ok(created)
    }

    /// Test / admin helper to force a schedule's `next_run_time` (e.g. for deterministic tests).
    pub fn set_schedule_next_run_time(&self, id: &str, next_run_time: &str) -> Result<Schedule> {
        let id = id.trim().strip_prefix("schedules/").unwrap_or(id.trim());
        let conn = self.conn();
        let n = conn.execute(
            "UPDATE schedules SET next_run_time = ?2 WHERE id = ?1",
            params![id, next_run_time],
        )?;
        if n == 0 {
            return Err(Error::NotFound(format!("schedules/{id} not found")));
        }
        get_schedule_conn(&conn, id)
    }

    // ── Invocation Tokens ───────────────────────────────────────────────────

    /// Mints a short-lived least-privilege `hbi_` token for a hook or action invocation.
    /// Returns `Ok(None)` when `token_mode == TokenMode::None`.
    #[allow(clippy::too_many_arguments)]
    pub fn issue_invocation_token(
        &self,
        token_mode: TokenMode,
        declared_scopes: &[String],
        caller: &Principal,
        caller_actor: &ActorContext,
        origin_target: &str,
        ttl_seconds: i64,
    ) -> Result<Option<(String, String)>> {
        if token_mode == TokenMode::None {
            return Ok(None);
        }
        let next_depth = caller_actor.trigger_depth.saturating_add(1);
        let expire_time = timefmt::after(ttl_seconds.max(10));
        let conn = self.conn();
        let (principal, scopes, cel_constraint) = match token_mode {
            TokenMode::None => unreachable!(),
            TokenMode::Scoped => (
                origin_target.to_string(),
                declared_scopes.to_vec(),
                None,
            ),
            TokenMode::DelegatedActor => {
                let effective_scopes = if declared_scopes.is_empty() {
                    match caller {
                        Principal::App { scopes, .. } => scopes.clone(),
                        _ => vec!["*:write".into(), "blobs:write".into(), "schema:read".into()],
                    }
                } else {
                    declared_scopes.to_vec()
                };
                let principal = match caller {
                    Principal::App {
                        id,
                        user: Some(u),
                        ..
                    } => format!("apps/{id}@{}", u.path),
                    other => other.path(),
                };
                (
                    principal,
                    effective_scopes,
                    caller_actor.token_constraint.clone(),
                )
            }
        };
        let (token_id, issued) = issue_hook_invocation_token_conn(
            &conn,
            &principal,
            expire_time,
            scopes,
            cel_constraint,
            origin_target,
            next_depth,
        )?;
        Ok(Some((token_id, issued.token)))
    }

    // ── Invocations & Queue State Machine ───────────────────────────────────

    /// Creates a synchronous invocation record (for `before_*` hooks or sync `actions`).
    #[allow(clippy::too_many_arguments)]
    pub fn create_sync_invocation(
        &self,
        kind: &str,
        target_kind: &str,
        target_id: &str,
        transport: TransportKind,
        worker_id: Option<&str>,
        collection: Option<&str>,
        record_id: Option<&str>,
        actor: &ActorContext,
        payload: Value,
    ) -> Result<Invocation> {
        let id = ids::generate("inv");
        let now = timefmt::now();
        let mut payload_obj = payload;
        if let Some(obj) = payload_obj.as_object_mut() {
            obj.insert("invocation_id".into(), json!(id));
        }
        let payload_s = serde_json::to_string(&payload_obj)
            .map_err(|e| Error::Internal(format!("can't serialize invocation payload: {e}")))?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO invocations (
                id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                result_json, error_json, duration_ms, create_time, update_time, complete_time
             ) VALUES (
                ?1, ?2, 'sync', ?3, ?4, ?5, ?6, NULL,
                'pending', 0, 1, ?7, NULL, NULL,
                ?8, ?9, ?10, ?11, ?12, ?13,
                NULL, NULL, NULL, ?7, ?7, NULL
             )",
            params![
                id,
                kind,
                target_kind,
                target_id,
                transport.as_str(),
                worker_id,
                now,
                collection,
                record_id,
                actor.path,
                actor.trigger_depth as i64,
                actor.origin_hook,
                payload_s,
            ],
        )?;
        get_invocation_conn(&conn, &id)
    }

    /// Atomically creates an AEP-151 `Operation` (`done: false`) + durable async `Invocation`
    /// for an async Custom Action.
    #[allow(clippy::too_many_arguments)]
    pub fn create_async_action_invocation(
        &self,
        action: &Action,
        collection: Option<&str>,
        record_id: Option<&str>,
        actor: &ActorContext,
        payload: Value,
    ) -> Result<(Operation, Invocation)> {
        let op_id = ids::generate("op");
        let inv_id = ids::generate("inv");
        let now = timefmt::now();
        let mut payload_obj = payload;
        if let Some(obj) = payload_obj.as_object_mut() {
            obj.insert("invocation_id".into(), json!(inv_id));
            obj.insert("operation".into(), json!(format!("operations/{op_id}")));
        }
        let payload_s = serde_json::to_string(&payload_obj)
            .map_err(|e| Error::Internal(format!("can't serialize invocation payload: {e}")))?;
        let op_meta = json!({
            "kind": "action",
            "action": action.path,
            "action_name": action.name,
            "invocation": format!("invocations/{inv_id}"),
            "collection": collection,
            "record_id": record_id,
            "create_time": now,
            "update_time": now,
        });

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let op = insert_operation_on_tx(&tx, &op_id, "action", &actor.path, &op_meta, None, &now)?;
        tx.execute(
            "INSERT INTO invocations (
                id, kind, mode, target_kind, target_id, transport, worker_id, operation_id,
                status, attempt, max_attempts, next_attempt_time, lease_token, lease_expire_time,
                collection, record_id, actor_path, trigger_depth, origin_hook, payload_json,
                result_json, error_json, duration_ms, create_time, update_time, complete_time
             ) VALUES (
                ?1, 'action', 'async', 'action', ?2, ?3, ?4, ?5,
                'pending', 0, ?6, ?7, NULL, NULL,
                ?8, ?9, ?10, ?11, ?12, ?13,
                NULL, NULL, NULL, ?7, ?7, NULL
             )",
            params![
                inv_id,
                action.id,
                action.transport.as_str(),
                action.worker_id,
                op_id,
                action.max_attempts,
                now,
                collection,
                record_id,
                actor.path,
                actor.trigger_depth as i64,
                actor.origin_hook,
                payload_s,
            ],
        )?;
        let inv = get_invocation_conn(&tx, &inv_id)?;
        let seq: i64 = tx.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM changes",
            [],
            |r| r.get(0),
        )?;
        tx.commit()?;
        drop(conn);
        self.notify_change_seq(seq);
        self.notify_outbox_invocations(std::slice::from_ref(&inv));
        Ok((op, inv))
    }

    pub fn has_enabled_auth_hook(&self, event: HookEvent) -> Result<bool> {
        has_enabled_auth_hook_conn(&self.conn(), event)
    }

    pub fn get_invocation(&self, id: &str) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        get_invocation_conn(&self.conn(), id)
    }

    pub fn list_invocations(&self, params_in: ListInvocationsParams) -> Result<Vec<Invocation>> {
        let conn = self.conn();
        let mut sql = String::from(INVOCATION_SELECT);
        let mut clauses: Vec<&str> = Vec::new();
        let mut vals: Vec<SqlValue> = Vec::new();
        if let Some(tk) = params_in.target_kind {
            clauses.push("target_kind = ?");
            vals.push(SqlValue::Text(tk));
        }
        if let Some(tid) = params_in.target_id {
            clauses.push("target_id = ?");
            vals.push(SqlValue::Text(tid));
        }
        if let Some(wid) = params_in.worker_id {
            clauses.push("worker_id = ?");
            vals.push(SqlValue::Text(wid));
        }
        if let Some(c) = params_in.collection {
            clauses.push("collection = ?");
            vals.push(SqlValue::Text(c));
        }
        if let Some(st) = params_in.status {
            clauses.push("status = ?");
            vals.push(SqlValue::Text(st.as_str().to_string()));
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        let limit = params_in.limit.unwrap_or(100).clamp(1, 500);
        sql.push_str(" ORDER BY create_time DESC, id DESC LIMIT ?");
        vals.push(SqlValue::Integer(limit));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(vals), invocation_from_row)?;
        rows.collect::<std::result::Result<_, _>>()
    }

    /// Atomically leases up to `max_items` due pull invocations for `worker_id` (sync prioritized first).
    pub fn lease_pull_invocations(
        &self,
        worker_id: &str,
        max_items: usize,
        lease_seconds: i64,
    ) -> Result<Vec<Invocation>> {
        let wid = normalize_worker_id(worker_id)?;
        let limit = max_items.clamp(1, 32) as i64;
        let now = timefmt::now();
        let lease_exp = timefmt::after(lease_seconds.clamp(5, 300));
        let mut conn = self.conn();
        let tx = conn.transaction()?;

        // Update worker presence heartbeat on every poll.
        tx.execute(
            "UPDATE workers SET last_heartbeat_time = ?2 WHERE id = ?1",
            params![wid, now],
        )?;

        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM invocations
                 WHERE transport = 'pull'
                   AND worker_id = ?1
                   AND (
                     (status = 'pending' AND next_attempt_time <= ?2)
                     OR (status = 'leased' AND mode = 'async' AND lease_expire_time IS NOT NULL AND lease_expire_time <= ?2 AND attempt < max_attempts)
                   )
                 ORDER BY CASE WHEN mode = 'sync' THEN 0 ELSE 1 END ASC, create_time ASC, id ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![wid, now, limit], |r| r.get(0))?;
            rows.collect::<std::result::Result<_, _>>()?
        };

        let mut leased = Vec::with_capacity(ids.len());
        for id in ids {
            let lease_token = format!("lease_{}", ids::random(16));
            tx.execute(
                "UPDATE invocations
                 SET status = 'leased',
                     attempt = attempt + 1,
                     lease_token = ?2,
                     lease_expire_time = ?3,
                     update_time = ?4
                 WHERE id = ?1",
                params![id, lease_token, lease_exp, now],
            )?;
            leased.push(get_invocation_conn(&tx, &id)?);
        }
        tx.commit()?;
        Ok(leased)
    }

    /// Atomically leases up to `max_items` due async Direct HTTP invocations for background dispatch.
    ///
    /// Each invocation's lease duration is sized to at least `max(lease_seconds, ceil(timeout_ms / 1000) + 30)`
    /// (clamped to `5..=360` seconds) so long-running HTTP deliveries never have their lease reclaimed
    /// mid-flight before the HTTP client timeout fires.
    pub fn lease_due_http_invocations(
        &self,
        max_items: usize,
        lease_seconds: i64,
    ) -> Result<Vec<Invocation>> {
        self.lease_due_transport_invocations(TransportKind::Http, max_items, lease_seconds)
    }

    /// Atomically leases up to `max_items` due async `transport: "ai"` invocations for background dispatch.
    pub fn lease_due_ai_invocations(
        &self,
        max_items: usize,
        lease_seconds: i64,
    ) -> Result<Vec<Invocation>> {
        self.lease_due_transport_invocations(TransportKind::Ai, max_items, lease_seconds)
    }

    fn lease_due_transport_invocations(
        &self,
        transport: TransportKind,
        max_items: usize,
        lease_seconds: i64,
    ) -> Result<Vec<Invocation>> {
        let limit = max_items.clamp(1, 32) as i64;
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let rows_meta: Vec<(String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, target_kind, target_id FROM invocations
                 WHERE transport = ?1
                   AND mode = 'async'
                   AND (
                     (status = 'pending' AND next_attempt_time <= ?2)
                     OR (status = 'leased' AND lease_expire_time IS NOT NULL AND lease_expire_time <= ?2 AND attempt < max_attempts)
                   )
                 ORDER BY create_time ASC, id ASC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![transport.as_str(), now, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut leased = Vec::with_capacity(rows_meta.len());
        for (id, target_kind, target_id) in rows_meta {
            let target_timeout_ms: Option<i64> = match target_kind.as_str() {
                "hook" => tx
                    .query_row(
                        "SELECT timeout_ms FROM hooks WHERE id = ?1",
                        params![target_id],
                        |r| r.get(0),
                    )
                    .optional()?,
                "schedule" => tx
                    .query_row(
                        "SELECT timeout_ms FROM schedules WHERE id = ?1",
                        params![target_id],
                        |r| r.get(0),
                    )
                    .optional()?,
                _ => tx
                    .query_row(
                        "SELECT timeout_ms FROM actions WHERE id = ?1",
                        params![target_id],
                        |r| r.get(0),
                    )
                    .optional()?,
            };
            let timeout_secs = target_timeout_ms
                .map(|ms| (ms.clamp(100, 300_000) + 999) / 1000)
                .unwrap_or(0);
            let effective_lease = (timeout_secs + 30).max(lease_seconds).clamp(5, 360);
            let lease_exp = timefmt::after(effective_lease);
            let lease_token = format!("lease_{}", ids::random(16));
            tx.execute(
                "UPDATE invocations
                 SET status = 'leased',
                     attempt = attempt + 1,
                     lease_token = ?2,
                     lease_expire_time = ?3,
                     update_time = ?4
                 WHERE id = ?1",
                params![id, lease_token, lease_exp, now],
            )?;
            leased.push(get_invocation_conn(&tx, &id)?);
        }
        tx.commit()?;
        Ok(leased)
    }

    /// Extends the lease on an in-flight invocation (requires matching `lease_token`).
    pub fn heartbeat_invocation(
        &self,
        id: &str,
        lease_token: &str,
        extend_seconds: i64,
    ) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        let now = timefmt::now();
        let new_exp = timefmt::after(extend_seconds.clamp(5, 360));
        let conn = self.conn();
        let cur = get_invocation_conn(&conn, id)?;
        if cur.status != InvocationStatus::Leased {
            return Err(Error::FailedPrecondition(format!(
                "invocations/{id} is not leased (status: {})",
                cur.status.as_str()
            )));
        }
        if cur.lease_token.as_deref() != Some(lease_token) {
            return Err(Error::FailedPrecondition("lease_token mismatch".into()));
        }
        conn.execute(
            "UPDATE invocations SET lease_expire_time = ?2, update_time = ?3 WHERE id = ?1",
            params![id, new_exp, now],
        )?;
        get_invocation_conn(&conn, id)
    }

    /// Marks an invocation `succeeded` and atomically completes any linked AEP-151 `Operation`.
    pub fn complete_invocation(
        &self,
        id: &str,
        lease_token: Option<&str>,
        result: Value,
        duration_ms: Option<i64>,
    ) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let cur = get_invocation_conn(&tx, id)?;
        if let Some(expected_lease) = lease_token {
            if cur.status != InvocationStatus::Leased {
                return Err(Error::FailedPrecondition(format!(
                    "invocations/{id} is not leased (status: {})",
                    cur.status.as_str()
                )));
            }
            if cur.lease_token.as_deref() != Some(expected_lease) {
                return Err(Error::FailedPrecondition("lease_token mismatch".into()));
            }
        }
        let result_s = serde_json::to_string(&result)
            .map_err(|e| Error::Internal(format!("can't serialize invocation result: {e}")))?;
        tx.execute(
            "UPDATE invocations
             SET status = 'succeeded',
                 result_json = ?2,
                 error_json = NULL,
                 lease_token = NULL,
                 lease_expire_time = NULL,
                 duration_ms = COALESCE(?3, duration_ms),
                 update_time = ?4,
                 complete_time = ?4
             WHERE id = ?1",
            params![id, result_s, duration_ms, now],
        )?;
        scrub_invocation_payload_on_tx(&tx, id, &cur.kind, &cur.payload)?;
        let mut notify_seq: Option<i64> = None;
        if let Some(ref op_id) = cur.operation_id {
            let op_response = result.get("output").cloned().unwrap_or(result);
            complete_operation_on_tx(&tx, op_id, Some(&op_response), None, &now)?;
            let seq: i64 = tx.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM changes",
                [],
                |r| r.get(0),
            )?;
            notify_seq = Some(seq);
        }
        let updated = get_invocation_conn(&tx, id)?;
        tx.commit()?;
        drop(conn);
        if let Some(seq) = notify_seq {
            self.notify_change_seq(seq);
        }
        Ok(updated)
    }

    /// Records a failure on an invocation. Retryable async invocations reschedule with exponential
    /// backoff; terminal failures enter `dead_letter` (async) or `failed` (sync) and complete
    /// any linked AEP-151 `Operation` with the error.
    pub fn fail_invocation(
        &self,
        id: &str,
        lease_token: Option<&str>,
        retryable: bool,
        error: Value,
        duration_ms: Option<i64>,
    ) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let cur = get_invocation_conn(&tx, id)?;
        if let Some(expected_lease) = lease_token {
            if cur.status != InvocationStatus::Leased {
                return Err(Error::FailedPrecondition(format!(
                    "invocations/{id} is not leased (status: {})",
                    cur.status.as_str()
                )));
            }
            if cur.lease_token.as_deref() != Some(expected_lease) {
                return Err(Error::FailedPrecondition("lease_token mismatch".into()));
            }
        }
        let err_s = serde_json::to_string(&error)
            .map_err(|e| Error::Internal(format!("can't serialize invocation error: {e}")))?;

        let will_retry =
            cur.mode == ExecutionMode::Async && retryable && cur.attempt < cur.max_attempts;
        let mut notify_seq: Option<i64> = None;
        if will_retry {
            let next_time = timefmt::after(backoff_seconds(cur.attempt));
            tx.execute(
                "UPDATE invocations
                 SET status = 'pending',
                     next_attempt_time = ?2,
                     lease_token = NULL,
                     lease_expire_time = NULL,
                     error_json = ?3,
                     duration_ms = COALESCE(?4, duration_ms),
                     update_time = ?5
                 WHERE id = ?1",
                params![id, next_time, err_s, duration_ms, now],
            )?;
        } else {
            let final_status = if cur.mode == ExecutionMode::Async {
                InvocationStatus::DeadLetter
            } else {
                InvocationStatus::Failed
            };
            tx.execute(
                "UPDATE invocations
                 SET status = ?2,
                     lease_token = NULL,
                     lease_expire_time = NULL,
                     error_json = ?3,
                     duration_ms = COALESCE(?4, duration_ms),
                     update_time = ?5,
                     complete_time = ?5
                 WHERE id = ?1",
                params![id, final_status.as_str(), err_s, duration_ms, now],
            )?;
            scrub_invocation_payload_on_tx(&tx, id, &cur.kind, &cur.payload)?;
            if let Some(ref op_id) = cur.operation_id {
                complete_operation_on_tx(&tx, op_id, None, Some(&error), &now)?;
                let seq: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM changes",
                    [],
                    |r| r.get(0),
                )?;
                notify_seq = Some(seq);
            }
        }
        let updated = get_invocation_conn(&tx, id)?;
        tx.commit()?;
        drop(conn);
        if let Some(seq) = notify_seq {
            self.notify_change_seq(seq);
        }
        Ok(updated)
    }

    /// Marks a synchronous invocation as `timed_out`.
    pub fn timeout_invocation(&self, id: &str, detail: &str, duration_ms: i64) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        let now = timefmt::now();
        let err = json!({
            "type": "about:blank",
            "title": "Hook Timed Out",
            "status": 504,
            "detail": detail,
        });
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let cur = get_invocation_conn(&tx, id)?;
        let changed = tx.execute(
            "UPDATE invocations
             SET status = 'timed_out',
                 lease_token = NULL,
                 lease_expire_time = NULL,
                 error_json = ?2,
                 duration_ms = ?3,
                 update_time = ?4,
                 complete_time = ?4
             WHERE id = ?1 AND status IN ('pending', 'leased')",
            params![id, err.to_string(), duration_ms, now],
        )?;
        if changed > 0 {
            scrub_invocation_payload_on_tx(&tx, id, &cur.kind, &cur.payload)?;
        }
        let updated = get_invocation_conn(&tx, id)?;
        tx.commit()?;
        Ok(updated)
    }

    /// Reclaims expired leases on async invocations: retries if attempts remain, else moves to `dead_letter`.
    pub fn reclaim_expired_leases(&self) -> Result<usize> {
        let now = timefmt::now();
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        struct ExpiredRow {
            id: String,
            kind: String,
            payload_json: String,
            attempt: i64,
            max_attempts: i64,
            op_id: Option<String>,
        }
        let expired: Vec<ExpiredRow> = {
            let mut stmt = tx.prepare(
                "SELECT id, kind, payload_json, attempt, max_attempts, operation_id FROM invocations
                 WHERE mode = 'async'
                   AND status = 'leased'
                   AND lease_expire_time IS NOT NULL
                   AND lease_expire_time <= ?1",
            )?;
            let rows = stmt.query_map(params![now], |r| {
                Ok(ExpiredRow {
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    payload_json: r.get(2)?,
                    attempt: r.get(3)?,
                    max_attempts: r.get(4)?,
                    op_id: r.get(5)?,
                })
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut count = 0usize;
        let mut touched_ops = false;
        for row in expired {
            let ExpiredRow {
                id,
                kind,
                payload_json,
                attempt,
                max_attempts,
                op_id,
            } = row;
            count += 1;
            let err = json!({
                "type": "about:blank",
                "title": "Invocation Lease Expired",
                "status": 504,
                "detail": "worker did not complete or renew lease before deadline",
            });
            if attempt < max_attempts {
                let next_time = timefmt::after(backoff_seconds(attempt));
                tx.execute(
                    "UPDATE invocations
                     SET status = 'pending',
                         next_attempt_time = ?2,
                         lease_token = NULL,
                         lease_expire_time = NULL,
                         error_json = ?3,
                         update_time = ?4
                     WHERE id = ?1",
                    params![id, next_time, err.to_string(), now],
                )?;
            } else {
                tx.execute(
                    "UPDATE invocations
                     SET status = 'dead_letter',
                         lease_token = NULL,
                         lease_expire_time = NULL,
                         error_json = ?2,
                         update_time = ?3,
                         complete_time = ?3
                     WHERE id = ?1",
                    params![id, err.to_string(), now],
                )?;
                let parsed_payload: Value =
                    serde_json::from_str(&payload_json).unwrap_or_else(|_| json!({}));
                scrub_invocation_payload_on_tx(&tx, &id, &kind, &parsed_payload)?;
                if let Some(ref oid) = op_id {
                    complete_operation_on_tx(&tx, oid, None, Some(&err), &now)?;
                    touched_ops = true;
                }
            }
        }
        let seq = if touched_ops {
            Some(tx.query_row(
                "SELECT COALESCE(MAX(seq), 0) FROM changes",
                [],
                |r| r.get(0),
            )?)
        } else {
            None
        };
        tx.commit()?;
        drop(conn);
        if let Some(s) = seq {
            self.notify_change_seq(s);
        }
        Ok(count)
    }

    /// Deletes up to `max_rows` terminal invocations (`succeeded`, `failed`,
    /// `dead_letter`, or `timed_out`) whose completion/update timestamp is at or
    /// before `now - retention_secs`. Active (`pending` / `leased`) invocations
    /// are never removed.
    pub fn prune_completed_invocations(
        &self,
        retention_secs: i64,
        max_rows: usize,
    ) -> Result<usize> {
        if max_rows == 0 {
            return Ok(0);
        }
        let cutoff = timefmt::after(-retention_secs.max(0));
        let limit = max_rows.min(i64::MAX as usize) as i64;
        let conn = self.conn();
        let deleted = conn.execute(
            "DELETE FROM invocations
             WHERE id IN (
                 SELECT id FROM invocations
                 WHERE status IN ('succeeded', 'failed', 'dead_letter', 'timed_out')
                   AND COALESCE(complete_time, update_time) <= ?1
                 ORDER BY COALESCE(complete_time, update_time) ASC
                 LIMIT ?2
             )",
            params![cutoff, limit],
        )?;
        Ok(deleted)
    }

    /// Re-enqueues a terminal async invocation (`failed`, `dead_letter`, or `timed_out`) for immediate retry.
    pub fn replay_invocation(&self, id: &str) -> Result<Invocation> {
        let id = id.trim().strip_prefix("invocations/").unwrap_or(id.trim());
        let now = timefmt::now();
        let conn = self.conn();
        let cur = get_invocation_conn(&conn, id)?;
        if cur.mode != ExecutionMode::Async {
            return Err(Error::FailedPrecondition(
                "only async invocations can be replayed".into(),
            ));
        }
        if is_sensitive_auth_kind(&cur.kind) {
            return Err(Error::FailedPrecondition(
                "auth lifecycle invocations cannot be replayed because one-time verification tokens are scrubbed on terminal completion; create a new invite or password reset instead".into(),
            ));
        }
        if !matches!(
            cur.status,
            InvocationStatus::Failed | InvocationStatus::DeadLetter | InvocationStatus::TimedOut
        ) {
            return Err(Error::FailedPrecondition(format!(
                "invocations/{id} has status \"{}\" and cannot be replayed",
                cur.status.as_str()
            )));
        }
        conn.execute(
            "UPDATE invocations
             SET status = 'pending',
                 attempt = 0,
                 next_attempt_time = ?2,
                 lease_token = NULL,
                 lease_expire_time = NULL,
                 error_json = NULL,
                 complete_time = NULL,
                 update_time = ?2
             WHERE id = ?1",
            params![id, now],
        )?;
        let inv = get_invocation_conn(&conn, id)?;
        drop(conn);
        self.notify_outbox_invocations(std::slice::from_ref(&inv));
        Ok(inv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Collection, Field, Kind};

    fn test_store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .register_collection(
                &Collection {
                    name: "invoices".into(),
                    parent: None,
                    type_name: "invoice".into(),
                    id_prefix: "iv".into(),
                    description: "Invoices".into(),
                    fields: vec![
                        Field {
                            required: true,
                            ..Field::new("title", Kind::string())
                        },
                        Field::new("total_cents", Kind::number()),
                    ],
                    policy: None,
                },
                "test",
            )
            .unwrap();
        store
    }

    #[test]
    fn worker_crud_auth_rotation_and_isolation() {
        let store = test_store();
        let created = store
            .create_worker(CreateWorkerInput {
                id: Some("billing-svc".into()),
                display_name: "Billing Service".into(),
                description: "Handles invoice hooks".into(),
                metadata: None,
            })
            .unwrap();
        assert!(created.token.starts_with("hbw_"));
        assert_eq!(created.worker.id, "billing-svc");
        assert!(!created.worker.online);

        // Worker token authenticates via authenticate_worker, NEVER via Store::authenticate.
        let authed = store.authenticate_worker(&created.token).unwrap();
        assert_eq!(authed.id, "billing-svc");
        assert!(store.authenticate(&created.token).is_err());

        // Heartbeat marks worker online.
        let hb = store
            .touch_worker_heartbeat("billing-svc", Some(&json!({"lang": "python"})))
            .unwrap();
        assert!(hb.online);
        assert_eq!(hb.metadata["lang"], "python");

        // Rotating token invalidates old token and issues a working replacement.
        let rotated = store.rotate_worker_token("billing-svc").unwrap();
        assert_ne!(rotated.token, created.token);
        assert!(store.authenticate_worker(&created.token).is_err());
        assert_eq!(
            store.authenticate_worker(&rotated.token).unwrap().id,
            "billing-svc"
        );
    }

    #[test]
    fn hook_validation_and_secret_isolation() {
        let store = test_store();
        store
            .create_worker(CreateWorkerInput {
                id: Some("w1".into()),
                ..Default::default()
            })
            .unwrap();

        // Wildcard "*" is rejected on before_* hooks.
        let err = store
            .create_hook(CreateHookInput {
                id: Some("bad-wild".into()),
                display_name: String::new(),
                description: String::new(),
                collection: "*".into(),
                event: HookEvent::BeforeCreate,
                priority: 10,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("w1".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 5,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap_err();
        assert!(err.to_string().contains("wildcard"));

        // HTTP hook stores signing secret privately without exposing it in Hook JSON.
        let hook = store
            .create_hook(CreateHookInput {
                id: Some("http-audit".into()),
                display_name: "Audit".into(),
                description: String::new(),
                collection: "*".into(),
                event: HookEvent::AfterCreate,
                priority: 50,
                enabled: true,
                filter_cel: Some("actor.is_authenticated == true".into()),
                transport: TransportKind::Http,
                worker_id: None,
                http_url: Some("https://example.com/hook".into()),
                http_secret: Some("whsec_super_secret".into()),
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: Some(10_000),
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::Scoped,
                token_scopes: vec!["invoices:read".into()],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();
        assert!(hook.has_http_secret);
        let serialized = serde_json::to_string(&hook).unwrap();
        assert!(!serialized.contains("whsec_super_secret"));
        assert_eq!(
            store.hook_signing_secret("hook", "http-audit").unwrap().as_deref(),
            Some("whsec_super_secret")
        );
    }

    #[test]
    fn transactional_outbox_atomicity_and_loop_suppression() {
        let store = test_store();
        let su = store
            .create_superuser("op@example.com", "password123", Some("Admin"), "test")
            .unwrap();
        let who = Principal::Superuser {
            id: su.id.clone(),
            email: su.email.clone(),
        };
        let actor = store.actor_context(&who).unwrap();

        store
            .create_worker(CreateWorkerInput {
                id: Some("w1".into()),
                ..Default::default()
            })
            .unwrap();
        store
            .create_hook(CreateHookInput {
                id: Some("on-invoice".into()),
                display_name: "On Invoice".into(),
                description: String::new(),
                collection: "invoices".into(),
                event: HookEvent::AfterCreate,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("w1".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::Scoped,
                token_scopes: vec!["invoices:write".into()],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();

        // Successful write atomically enqueues one after_create invocation.
        let ctx = OutboxEventContext::from_actor(actor.clone(), vec!["title".into()]);
        let (rec, enqueued) = store
            .create_as_with_outbox(
                "invoices",
                Some("iv1"),
                json!({"title": "First", "total_cents": 100}),
                &who.path(),
                None,
                Some(&ctx),
            )
            .unwrap();
        assert_eq!(rec.id, "iv1");
        assert_eq!(enqueued.len(), 1);
        assert_eq!(enqueued[0].status, InvocationStatus::Pending);

        // Duplicate ID rolls back — zero extra invocations created.
        assert!(store
            .create_as_with_outbox(
                "invoices",
                Some("iv1"),
                json!({"title": "Dup"}),
                &who.path(),
                None,
                Some(&ctx),
            )
            .is_err());
        assert_eq!(
            store
                .list_invocations(ListInvocationsParams::default())
                .unwrap()
                .len(),
            1
        );

        // Invocation token carries origin_hook & incremented trigger_depth; self-trigger is skipped.
        let (tok_id, secret) = store
            .issue_invocation_token(
                TokenMode::Scoped,
                &["invoices:write".into()],
                &who,
                &actor,
                "hooks/on-invoice",
                60,
            )
            .unwrap()
            .unwrap();
        assert!(secret.starts_with("hbi_"));
        let (hook_principal, meta) = store.authenticate_with_hook_meta(&secret).unwrap();
        assert!(!hook_principal.is_superuser());
        assert_eq!(meta.origin_hook.as_deref(), Some("hooks/on-invoice"));
        assert_eq!(meta.trigger_depth, 1);

        let self_actor = store
            .actor_context(&hook_principal)
            .unwrap()
            .with_hook_meta(meta.origin_hook, meta.trigger_depth);
        let self_ctx = OutboxEventContext::from_actor(self_actor, vec!["title".into()]);
        let (_, self_enqueued) = store
            .create_as_with_outbox(
                "invoices",
                Some("iv2"),
                json!({"title": "From Hook"}),
                &hook_principal.path(),
                None,
                Some(&self_ctx),
            )
            .unwrap();
        assert!(self_enqueued.is_empty());

        store.revoke_token_by_id(&tok_id).unwrap();
        assert!(store.authenticate(&secret).is_err());
    }

    #[test]
    fn lease_fencing_retries_dead_letter_replay_and_async_action_operation() {
        let store = test_store();
        let su = store
            .create_superuser("op@example.com", "password123", Some("Admin"), "test")
            .unwrap();
        let who = Principal::Superuser {
            id: su.id.clone(),
            email: su.email.clone(),
        };
        let actor = store.actor_context(&who).unwrap();

        store
            .create_worker(CreateWorkerInput {
                id: Some("w1".into()),
                ..Default::default()
            })
            .unwrap();
        let action = store
            .create_action(CreateActionInput {
                id: Some("invoices-void".into()),
                name: "void".into(),
                scope: ActionScope::Record,
                collection: Some("invoices".into()),
                display_name: "Void Invoice".into(),
                description: "Voids an invoice".into(),
                enabled: true,
                execution_mode: ExecutionMode::Async,
                input_schema: None,
                output_schema: None,
                transport: TransportKind::Pull,
                worker_id: Some("w1".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: Some(15_000),
                max_attempts: 2,
                allow_cel: "actor.is_authenticated == true".into(),
                require_proposal_cel: None,
                expose_mcp: true,
                token_mode: TokenMode::None,
                token_scopes: vec![],
            })
            .unwrap();

        let (op, inv) = store
            .create_async_action_invocation(
                &action,
                Some("invoices"),
                Some("iv1"),
                &actor,
                json!({"input": {"reason": "dup"}}),
            )
            .unwrap();
        assert!(!op.done);
        assert_eq!(inv.operation_id.as_deref(), Some(op.id.as_str()));

        // Lease invocation.
        let leased = store.lease_pull_invocations("w1", 5, 30).unwrap();
        assert_eq!(leased.len(), 1);
        let lt = leased[0].lease_token.clone().unwrap();
        assert_eq!(leased[0].attempt, 1);

        // Wrong lease token is rejected.
        assert!(store
            .complete_invocation(&inv.id, Some("wrong"), json!({}), None)
            .is_err());

        // Heartbeat succeeds with matching lease token.
        store.heartbeat_invocation(&inv.id, &lt, 60).unwrap();

        // Fail attempt 1 (retryable) -> back to pending; fail attempt 2 -> dead_letter & completes op with error.
        let retry = store
            .fail_invocation(&inv.id, Some(&lt), true, json!({"detail": "temp"}), Some(12))
            .unwrap();
        assert_eq!(retry.status, InvocationStatus::Pending);

        // Fast-forward next_attempt_time for deterministic retry lease.
        store
            .conn()
            .execute(
                "UPDATE invocations SET next_attempt_time = '2000-01-01T00:00:00Z' WHERE id = ?1",
                params![inv.id],
            )
            .unwrap();
        let leased2 = store.lease_pull_invocations("w1", 5, 30).unwrap();
        assert_eq!(leased2.len(), 1);
        let lt2 = leased2[0].lease_token.clone().unwrap();
        assert_eq!(leased2[0].attempt, 2);

        let dead = store
            .fail_invocation(&inv.id, Some(&lt2), true, json!({"detail": "boom"}), Some(20))
            .unwrap();
        assert_eq!(dead.status, InvocationStatus::DeadLetter);

        let op_done = store.get_operation(&who, &op.id).unwrap();
        assert!(op_done.done);
        assert!(op_done.error.is_some());

        // Replay resets invocation to pending and allows successful completion.
        let replayed = store.replay_invocation(&inv.id).unwrap();
        assert_eq!(replayed.status, InvocationStatus::Pending);
        assert_eq!(replayed.attempt, 0);

        let leased3 = store.lease_pull_invocations("w1", 5, 30).unwrap();
        let lt3 = leased3[0].lease_token.clone().unwrap();
        let done = store
            .complete_invocation(&inv.id, Some(&lt3), json!({"output": {"voided": true}}), Some(8))
            .unwrap();
        assert_eq!(done.status, InvocationStatus::Succeeded);
        let op_ok = store.get_operation(&who, &op.id).unwrap();
        assert_eq!(op_ok.response, Some(json!({"voided": true})));
    }

    #[test]
    fn http_lease_aligns_with_long_timeout_ms() {
        let store = test_store();
        let su = store
            .create_superuser("lease@example.com", "password123", Some("Admin"), "test")
            .unwrap();
        let who = Principal::Superuser {
            id: su.id.clone(),
            email: su.email.clone(),
        };
        let actor = store.actor_context(&who).unwrap();

        store
            .create_hook(CreateHookInput {
                id: Some("slow-http-hook".into()),
                display_name: "Slow HTTP hook".into(),
                description: String::new(),
                collection: "invoices".into(),
                event: HookEvent::AfterCreate,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Http,
                worker_id: None,
                http_url: Some("https://example.invalid/slow".into()),
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: Some(180_000),
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();

        let ctx = OutboxEventContext::from_actor(actor, vec!["title".into()]);
        let (_, enqueued) = store
            .create_as_with_outbox(
                "invoices",
                Some("iv-slow"),
                json!({"title": "Slow HTTP"}),
                &who.path(),
                None,
                Some(&ctx),
            )
            .unwrap();
        assert_eq!(enqueued.len(), 1);

        // Even when the dispatcher passes a 60s default lease, a 180s HTTP timeout
        // must get a lease of at least 180 + 30 = 210s so it isn't reclaimed mid-flight.
        let leased = store.lease_due_http_invocations(8, 60).unwrap();
        assert_eq!(leased.len(), 1);
        let exp = leased[0]
            .lease_expire_time
            .as_deref()
            .expect("lease_expire_time set");
        let min_expected = timefmt::after(195);
        let max_expected = timefmt::after(225);
        assert!(
            exp >= min_expected.as_str() && exp <= max_expected.as_str(),
            "expected lease_expire_time ({exp}) in [{min_expected}, {max_expected}]"
        );
    }

    #[test]
    fn nested_collection_paths_in_hooks_and_actions() {
        let store = test_store();
        store
            .create_worker(CreateWorkerInput {
                id: Some("w-nested".into()),
                ..Default::default()
            })
            .unwrap();

        for coll in ["users", "users/notes", "gift-cards/transactions", "projects/milestones/tasks"] {
            let h = store
                .create_hook(CreateHookInput {
                    id: None,
                    display_name: format!("Hook for {coll}"),
                    description: String::new(),
                    collection: coll.into(),
                    event: HookEvent::BeforeCreate,
                    priority: 50,
                    enabled: true,
                    filter_cel: None,
                    transport: TransportKind::Pull,
                    worker_id: Some("w-nested".into()),
                    http_url: None,
                    http_secret: None,
                    http_headers: BTreeMap::new(),
                ai_config: None,
                    timeout_ms: None,
                    failure_policy: FailurePolicy::FailClosed,
                    max_attempts: 3,
                    recheck_on_approval: false,
                    token_mode: TokenMode::None,
                    token_scopes: vec![],
                    allow_self_trigger: false,
                    mutates_fields: vec![],
                    can_require_proposal: false,
                })
                .unwrap_or_else(|e| panic!("expected hook on \"{coll}\" to succeed: {e}"));
            assert_eq!(h.collection, coll);
            assert_eq!(
                store.matching_before_hooks(coll, HookEvent::BeforeCreate, None).unwrap().len(),
                1
            );
        }

        // Actions also accept nested collection keys and derive a valid slug ID.
        let act = store
            .create_action(CreateActionInput {
                id: None,
                name: "reverse".into(),
                scope: ActionScope::Record,
                collection: Some("gift-cards/transactions".into()),
                display_name: "Reverse".into(),
                description: String::new(),
                enabled: true,
                execution_mode: ExecutionMode::Sync,
                input_schema: None,
                output_schema: None,
                transport: TransportKind::Pull,
                worker_id: Some("w-nested".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                max_attempts: 2,
                allow_cel: "actor.is_authenticated == true".into(),
                require_proposal_cel: None,
                expose_mcp: true,
                token_mode: TokenMode::None,
                token_scopes: vec![],
            })
            .unwrap();
        assert_eq!(act.collection.as_deref(), Some("gift-cards/transactions"));
        assert_eq!(act.id, "gift-cards-transactions-reverse");

        // Rejects reserved, malformed, and over-nested paths.
        for bad in [
            "",
            "/users/notes",
            "users/notes/",
            "users//notes",
            "users/devices",
            "users/passkeys",
            "gift-cards/revisions",
            "gift-cards/grants",
            "hooks",
            "apps/items",
            "a/b/c/d/e/f",
            "Users/notes",
        ] {
            let res = store.create_hook(CreateHookInput {
                id: None,
                display_name: String::new(),
                description: String::new(),
                collection: bad.into(),
                event: HookEvent::AfterCreate,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("w-nested".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            });
            assert!(res.is_err(), "hook collection \"{bad}\" should be rejected");
        }
    }

    #[test]
    fn auth_lifecycle_hooks_enqueue_redact_scrub_and_block_ai() {
        let store = test_store();
        store
            .create_worker(CreateWorkerInput {
                id: Some("mailer".into()),
                ..Default::default()
            })
            .unwrap();
        store
            .create_group(crate::CreateGroupInput {
                id: "members".into(),
                display_name: "Members".into(),
                description: String::new(),
            })
            .unwrap();

        // Guardrails: auth_* requires collection "auth" and forbids transport "ai".
        assert!(store
            .create_hook(CreateHookInput {
                id: Some("bad-coll".into()),
                display_name: String::new(),
                description: String::new(),
                collection: "users".into(),
                event: HookEvent::AuthInviteCreated,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .is_err());

        assert!(store
            .create_hook(CreateHookInput {
                id: Some("bad-ai".into()),
                display_name: String::new(),
                description: String::new(),
                collection: "auth".into(),
                event: HookEvent::AuthInviteCreated,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Ai,
                worker_id: None,
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: Some(AiHandlerConfig {
                    prompt: "Send email".into(),
                    ..Default::default()
                }),
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .is_err());

        assert!(store
            .create_hook(CreateHookInput {
                id: Some("bad-non-auth-event".into()),
                display_name: String::new(),
                description: String::new(),
                collection: "auth".into(),
                event: HookEvent::AfterCreate,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 3,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .is_err());

        // Register valid pull hooks for all three auth lifecycle events + users after_create.
        let invite_hook = store
            .create_hook(CreateHookInput {
                id: Some("send-invite".into()),
                display_name: "Send Invite".into(),
                description: String::new(),
                collection: "auth".into(),
                event: HookEvent::AuthInviteCreated,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 2,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();

        // Updating an auth hook to transport "ai" is also rejected.
        assert!(store
            .update_hook(
                &invite_hook.id,
                UpdateHookInput {
                    transport: Some(TransportKind::Ai),
                    ai_config: Some(Some(AiHandlerConfig {
                        prompt: "nope".into(),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .is_err());

        assert!(!store
            .has_enabled_auth_hook(HookEvent::AuthPasswordResetRequested)
            .unwrap());
        store
            .create_hook(CreateHookInput {
                id: Some("send-reset".into()),
                display_name: "Send Reset".into(),
                description: String::new(),
                collection: "auth".into(),
                event: HookEvent::AuthPasswordResetRequested,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 1,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();
        assert!(store
            .has_enabled_auth_hook(HookEvent::AuthPasswordResetRequested)
            .unwrap());

        store
            .create_hook(CreateHookInput {
                id: Some("send-verify".into()),
                display_name: "Send Verify".into(),
                description: String::new(),
                collection: "auth".into(),
                event: HookEvent::AuthEmailVerificationRequested,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 1,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();

        store
            .create_hook(CreateHookInput {
                id: Some("link-member".into()),
                display_name: "Link Member".into(),
                description: String::new(),
                collection: "users".into(),
                event: HookEvent::AfterCreate,
                priority: 100,
                enabled: true,
                filter_cel: None,
                transport: TransportKind::Pull,
                worker_id: Some("mailer".into()),
                http_url: None,
                http_secret: None,
                http_headers: BTreeMap::new(),
                ai_config: None,
                timeout_ms: None,
                failure_policy: FailurePolicy::FailClosed,
                max_attempts: 1,
                recheck_on_approval: false,
                token_mode: TokenMode::None,
                token_scopes: vec![],
                allow_self_trigger: false,
                mutates_fields: vec![],
                can_require_proposal: false,
            })
            .unwrap();

        // Metadata validation: non-object and oversized objects are rejected.
        assert!(store
            .create_user_invite_with_metadata(
                Some("bad@example.com"),
                &[],
                Some(&json!("not-an-object")),
                3600,
                "superusers/admin",
            )
            .is_err());
        let huge = "x".repeat(crate::MAX_INVITE_METADATA_BYTES + 10);
        assert!(store
            .create_user_invite_with_metadata(
                Some("huge@example.com"),
                &[],
                Some(&json!({ "blob": huge })),
                3600,
                "superusers/admin",
            )
            .is_err());

        // Create invite with metadata & group.
        store
            .update_auth_settings(
                crate::AuthSettingsPatch {
                    signup_mode: Some(crate::SignupMode::InviteOnly),
                    ..Default::default()
                },
                "superusers/admin",
            )
            .unwrap();
        let meta = json!({
            "church_name": "Grace Community",
            "member_path": "churches/ch1/members/m1",
        });
        let invite = store
            .create_user_invite_with_metadata(
                Some("alice@example.com"),
                &["groups/members".into()],
                Some(&meta),
                3600,
                "superusers/admin",
            )
            .unwrap();
        assert_eq!(invite.metadata.as_ref(), Some(&meta));

        let listed_invites = store.list_user_invites(None).unwrap();
        assert_eq!(listed_invites.len(), 1);
        assert_eq!(listed_invites[0].metadata.as_ref(), Some(&meta));

        // Admin read path redacts verification_token while invocation is still pending.
        let pending = store
            .list_invocations(ListInvocationsParams {
                collection: Some("auth".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(pending.len(), 1);
        let redacted = pending[0].clone().redacted_for_read();
        assert_eq!(
            redacted.payload["verification_token"],
            REDACTED_SECRET_PLACEHOLDER
        );
        assert_eq!(redacted.payload["metadata"], meta);

        // Pull worker lease receives the real one-time verification_token.
        let leased = store.lease_pull_invocations("mailer", 4, 30).unwrap();
        assert_eq!(leased.len(), 1);
        assert_eq!(leased[0].kind, "auth_invite_created");
        assert_eq!(leased[0].payload["verification_token"], invite.token);
        assert_eq!(leased[0].payload["email"], "alice@example.com");
        assert_eq!(leased[0].payload["metadata"], meta);

        // Completing the invocation scrubs verification_token in SQLite.
        let lt = leased[0].lease_token.clone().unwrap();
        let completed = store
            .complete_invocation(&leased[0].id, Some(&lt), json!({"sent": true}), Some(12))
            .unwrap();
        assert_eq!(completed.status, InvocationStatus::Succeeded);
        assert_eq!(
            completed.payload["verification_token"],
            REDACTED_SECRET_PLACEHOLDER
        );
        let persisted = store.get_invocation(&leased[0].id).unwrap();
        assert_eq!(
            persisted.payload["verification_token"],
            REDACTED_SECRET_PLACEHOLDER
        );

        // Redeeming the invite emits users after_create with invite: { id, groups, metadata }.
        let (user, _sess) = store
            .sign_up_user(
                "alice@example.com",
                "password1234",
                Some("Alice"),
                Some(&invite.token),
            )
            .unwrap();
        let user_invs = store.lease_pull_invocations("mailer", 4, 30).unwrap();
        assert_eq!(user_invs.len(), 1);
        assert_eq!(user_invs[0].kind, "after_create");
        assert_eq!(user_invs[0].collection.as_deref(), Some("users"));
        assert_eq!(user_invs[0].payload["invite"]["id"], invite.id);
        assert_eq!(
            user_invs[0].payload["invite"]["groups"],
            json!(["groups/members"])
        );
        assert_eq!(user_invs[0].payload["invite"]["metadata"], meta);
        let ult = user_invs[0].lease_token.clone().unwrap();
        store
            .complete_invocation(&user_invs[0].id, Some(&ult), json!({}), Some(5))
            .unwrap();

        // Password reset enqueues auth_password_reset_requested; terminal dead_letter scrubs token & blocks replay.
        let reset = store
            .request_password_reset("alice@example.com")
            .unwrap()
            .expect("active user gets reset token");
        let reset_leased = store.lease_pull_invocations("mailer", 4, 30).unwrap();
        assert_eq!(reset_leased.len(), 1);
        assert_eq!(reset_leased[0].kind, "auth_password_reset_requested");
        assert_eq!(reset_leased[0].payload["verification_token"], reset.token);
        assert_eq!(reset_leased[0].payload["principal"], user.path());
        let rlt = reset_leased[0].lease_token.clone().unwrap();
        let dead = store
            .fail_invocation(
                &reset_leased[0].id,
                Some(&rlt),
                false,
                json!({"detail": "smtp down"}),
                Some(20),
            )
            .unwrap();
        assert_eq!(dead.status, InvocationStatus::DeadLetter);
        assert_eq!(
            dead.payload["verification_token"],
            REDACTED_SECRET_PLACEHOLDER
        );
        assert!(store.replay_invocation(&dead.id).is_err());

        // Email verification token creation enqueues auth_email_verification_requested.
        let verify = store
            .create_verification_token(
                "email_verify",
                Some(&user.path()),
                Some("alice@example.com"),
                3600,
                &user.path(),
            )
            .unwrap();
        let verify_leased = store.lease_pull_invocations("mailer", 4, 30).unwrap();
        assert_eq!(verify_leased.len(), 1);
        assert_eq!(verify_leased[0].kind, "auth_email_verification_requested");
        assert_eq!(verify_leased[0].payload["verification_token"], verify.token);
    }

    #[test]
    fn prune_completed_invocations_reclaims_only_expired_terminal_rows() {
        let store = Store::open_in_memory().unwrap();
        let old_ts = timefmt::after(-30 * 24 * 60 * 60);
        let fresh_ts = timefmt::after(-60);

        let insert_row = |id: &str, status: &str, ts: &str, complete: Option<&str>| {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO invocations (
                    id, kind, mode, target_kind, target_id, transport, worker_id,
                    status, attempt, max_attempts, next_attempt_time,
                    actor_path, payload_json, create_time, update_time, complete_time
                 ) VALUES (
                    ?1, 'after_update', 'async', 'hook', 'hk_1', 'pull', 'w1',
                    ?2, 1, 5, ?3,
                    'users/u1', '{}', ?3, ?3, ?4
                 )",
                params![id, status, ts, complete],
            )
            .unwrap();
        };

        // Expired terminal rows (all 4 terminal statuses)
        insert_row("inv_old_ok", "succeeded", &old_ts, Some(&old_ts));
        insert_row("inv_old_fail", "failed", &old_ts, Some(&old_ts));
        insert_row("inv_old_dlq", "dead_letter", &old_ts, Some(&old_ts));
        insert_row("inv_old_to", "timed_out", &old_ts, None);

        // Fresh terminal row within retention window
        insert_row("inv_fresh_ok", "succeeded", &fresh_ts, Some(&fresh_ts));

        // Old active rows must NEVER be pruned
        insert_row("inv_old_pending", "pending", &old_ts, None);
        insert_row("inv_old_leased", "leased", &old_ts, None);

        // Respect batch limit first
        let batch1 = store
            .prune_completed_invocations(DEFAULT_INVOCATION_RETENTION_SECS, 2)
            .unwrap();
        assert_eq!(batch1, 2);

        // Remaining 2 expired terminal rows get pruned on next pass
        let batch2 = store
            .prune_completed_invocations(DEFAULT_INVOCATION_RETENTION_SECS, 10)
            .unwrap();
        assert_eq!(batch2, 2);

        // Third pass deletes nothing
        let batch3 = store
            .prune_completed_invocations(DEFAULT_INVOCATION_RETENTION_SECS, 10)
            .unwrap();
        assert_eq!(batch3, 0);

        // Verify surviving rows are exactly fresh terminal + active rows
        let remaining: Vec<String> = {
            let conn = store.conn();
            let mut stmt = conn
                .prepare("SELECT id FROM invocations ORDER BY id ASC")
                .unwrap();
            stmt.query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect()
        };
        assert_eq!(
            remaining,
            vec!["inv_fresh_ok", "inv_old_leased", "inv_old_pending"]
        );
    }
}

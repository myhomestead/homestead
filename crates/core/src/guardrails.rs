//! Runtime agent guardrails: global kill switch (`agent_mode`) and per-agent
//! write-rate / blast-radius circuit breakers (`agent_write_limits`).

use chrono::{Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::policy::ActorContext;
use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub const SETTING_AGENT_MODE: &str = "agent_mode";
pub const SETTING_AGENT_MODE_UPDATE_TIME: &str = "agent_mode_update_time";

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS agent_write_limits (
    app_id              TEXT PRIMARY KEY,
    max_writes_per_hour INTEGER,
    max_deletes_per_day INTEGER,
    on_limit            TEXT NOT NULL DEFAULT 'require_proposal',
    update_time         TEXT NOT NULL
);
"#;

/// Global runtime mode applied to all agent principals (`actor.is_agent == true`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Normal operation: collection policies, grants, and per-agent limits apply.
    #[default]
    Active,
    /// Downgrade every agent write (`Allow`) to `RequireProposal`.
    ProposeOnly,
    /// Agents may read data, but all agent writes and proposals are denied (`403`).
    ReadOnly,
    /// Emergency kill switch: all agent reads, writes, and MCP requests return `503`.
    Paused,
}

impl AgentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentMode::Active => "active",
            AgentMode::ProposeOnly => "propose_only",
            AgentMode::ReadOnly => "read_only",
            AgentMode::Paused => "paused",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(AgentMode::Active),
            "propose_only" => Ok(AgentMode::ProposeOnly),
            "read_only" => Ok(AgentMode::ReadOnly),
            "paused" => Ok(AgentMode::Paused),
            other => Err(Error::invalid(format!(
                "invalid agent_mode \"{other}\": expected active, propose_only, read_only, or paused"
            ))),
        }
    }
}

/// Action taken when a per-agent write-rate or delete-rate limit is exceeded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitAction {
    /// Reject the write immediately with `429 Too Many Requests`.
    Deny,
    /// Downgrade the write to `RequireProposal` so a human must approve it.
    #[default]
    RequireProposal,
}

impl LimitAction {
    pub fn as_str(self) -> &'static str {
        match self {
            LimitAction::Deny => "deny",
            LimitAction::RequireProposal => "require_proposal",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deny" => Ok(LimitAction::Deny),
            "require_proposal" => Ok(LimitAction::RequireProposal),
            other => Err(Error::invalid(format!(
                "invalid on_limit \"{other}\": expected deny or require_proposal"
            ))),
        }
    }
}

/// Global agent guardrail snapshot returned by `GET/PATCH /v1/homestead/agent-guardrails`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentGuardrails {
    pub agent_mode: AgentMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_time: Option<String>,
}

/// Per-agent velocity / blast-radius circuit breaker configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentWriteLimits {
    pub app_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_writes_per_hour: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deletes_per_day: Option<i64>,
    #[serde(default)]
    pub on_limit: LimitAction,
    pub update_time: String,
}

/// Patch/set body for `PATCH /v1/apps/{id}/guardrails`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SetAgentWriteLimitsInput {
    #[serde(default)]
    pub max_writes_per_hour: Option<i64>,
    #[serde(default)]
    pub max_deletes_per_day: Option<i64>,
    #[serde(default)]
    pub on_limit: Option<LimitAction>,
}

/// Outcome of evaluating global + per-agent guardrails for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardrailOutcome {
    Allow,
    RequireProposal(String),
    Deny(String),
    RateLimited(String),
    Paused(String),
}

impl GuardrailOutcome {
    /// Converts blocking outcomes (`Paused`, `RateLimited`, `Deny`) into `Error`.
    pub fn into_error_if_blocked(self) -> Result<Self> {
        match self {
            GuardrailOutcome::Paused(msg) => Err(Error::Problem {
                status: 503,
                title: "Agents paused".into(),
                detail: msg,
                field_errors: None,
            }),
            GuardrailOutcome::RateLimited(msg) => Err(Error::ResourceExhausted(msg)),
            GuardrailOutcome::Deny(msg) => Err(Error::PermissionDenied(msg)),
            other => Ok(other),
        }
    }
}

fn validate_limits(max_writes_per_hour: Option<i64>, max_deletes_per_day: Option<i64>) -> Result<()> {
    if let Some(w) = max_writes_per_hour {
        if w < 0 {
            return Err(Error::invalid("max_writes_per_hour must be >= 0"));
        }
    }
    if let Some(d) = max_deletes_per_day {
        if d < 0 {
            return Err(Error::invalid("max_deletes_per_day must be >= 0"));
        }
    }
    Ok(())
}

pub(crate) fn agent_mode_conn(conn: &Connection) -> Result<AgentMode> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![SETTING_AGENT_MODE],
            |r| r.get(0),
        )
        .optional()?;
    match raw {
        Some(v) => Ok(AgentMode::parse(&v).unwrap_or(AgentMode::Active)),
        None => Ok(AgentMode::Active),
    }
}

pub(crate) fn get_agent_write_limits_conn(
    conn: &Connection,
    app_id: &str,
) -> Result<Option<AgentWriteLimits>> {
    conn.query_row(
        "SELECT app_id, max_writes_per_hour, max_deletes_per_day, on_limit, update_time
         FROM agent_write_limits WHERE app_id = ?1",
        params![app_id],
        |r| {
            let on_limit_s: String = r.get(3)?;
            Ok(AgentWriteLimits {
                app_id: r.get(0)?,
                max_writes_per_hour: r.get(1)?,
                max_deletes_per_day: r.get(2)?,
                on_limit: LimitAction::parse(&on_limit_s).unwrap_or(LimitAction::RequireProposal),
                update_time: r.get(4)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn set_agent_write_limits_conn(
    conn: &Connection,
    app_id: &str,
    input: &SetAgentWriteLimitsInput,
) -> Result<AgentWriteLimits> {
    ids::validate(app_id)?;
    validate_limits(input.max_writes_per_hour, input.max_deletes_per_day)?;
    let now = timefmt::now();
    let on_limit = input.on_limit.unwrap_or_default();
    conn.execute(
        "INSERT INTO agent_write_limits (app_id, max_writes_per_hour, max_deletes_per_day, on_limit, update_time)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(app_id) DO UPDATE SET
           max_writes_per_hour = excluded.max_writes_per_hour,
           max_deletes_per_day = excluded.max_deletes_per_day,
           on_limit = excluded.on_limit,
           update_time = excluded.update_time",
        params![
            app_id,
            input.max_writes_per_hour,
            input.max_deletes_per_day,
            on_limit.as_str(),
            now,
        ],
    )?;
    Ok(AgentWriteLimits {
        app_id: app_id.to_string(),
        max_writes_per_hour: input.max_writes_per_hour,
        max_deletes_per_day: input.max_deletes_per_day,
        on_limit,
        update_time: now,
    })
}

pub(crate) fn check_agent_guardrails_conn(
    conn: &Connection,
    actor: &ActorContext,
    is_write: bool,
    is_delete: bool,
) -> Result<GuardrailOutcome> {
    if !actor.is_agent {
        return Ok(GuardrailOutcome::Allow);
    }
    let mode = agent_mode_conn(conn)?;
    match mode {
        AgentMode::Paused => {
            return Ok(GuardrailOutcome::Paused(
                "all agent access is currently paused by an administrator".into(),
            ));
        }
        AgentMode::ReadOnly if is_write => {
            return Ok(GuardrailOutcome::Deny(
                "global agent guardrails are set to read_only".into(),
            ));
        }
        AgentMode::ProposeOnly if is_write => {
            // Still check hard-deny per-agent circuit breakers first if configured;
            // otherwise downgrade to RequireProposal.
            if let Some(outcome) = check_write_velocity_conn(conn, actor, is_delete)? {
                return Ok(outcome);
            }
            return Ok(GuardrailOutcome::RequireProposal(
                "global agent guardrails are set to propose_only".into(),
            ));
        }
        _ => {}
    }

    if is_write {
        if let Some(outcome) = check_write_velocity_conn(conn, actor, is_delete)? {
            return Ok(outcome);
        }
    }

    Ok(GuardrailOutcome::Allow)
}

fn check_write_velocity_conn(
    conn: &Connection,
    actor: &ActorContext,
    is_delete: bool,
) -> Result<Option<GuardrailOutcome>> {
    let app_id = actor
        .client
        .as_deref()
        .and_then(|c| c.strip_prefix("apps/"))
        .or_else(|| actor.path.strip_prefix("apps/"));
    let Some(app_id) = app_id else {
        return Ok(None);
    };
    let Some(limits) = get_agent_write_limits_conn(conn, app_id)? else {
        return Ok(None);
    };
    let actor_path = format!("apps/{app_id}");
    let now = Utc::now();

    if is_delete {
        if let Some(max_del) = limits.max_deletes_per_day {
            let cutoff = (now - Duration::hours(24)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            let used: i64 = conn.query_row(
                "SELECT COUNT(*) FROM changes
                 WHERE actor = ?1
                   AND collection NOT IN ('operations', 'proposals')
                   AND op = 'delete'
                   AND time >= ?2",
                params![actor_path, cutoff],
                |r| r.get(0),
            )?;
            if used >= max_del {
                let msg = format!(
                    "agent {actor_path} reached delete circuit breaker ({used}/{max_del} deletes in 24h)"
                );
                return Ok(Some(match limits.on_limit {
                    LimitAction::Deny => GuardrailOutcome::RateLimited(msg),
                    LimitAction::RequireProposal => GuardrailOutcome::RequireProposal(msg),
                }));
            }
        }
    }

    if let Some(max_writes) = limits.max_writes_per_hour {
        let cutoff = (now - Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let used: i64 = conn.query_row(
            "SELECT COUNT(*) FROM changes
             WHERE actor = ?1
               AND collection NOT IN ('operations', 'proposals')
               AND op IN ('create', 'update', 'delete')
               AND time >= ?2",
            params![actor_path, cutoff],
            |r| r.get(0),
        )?;
        if used >= max_writes {
            let msg = format!(
                "agent {actor_path} reached write circuit breaker ({used}/{max_writes} writes in 1h)"
            );
            return Ok(Some(match limits.on_limit {
                LimitAction::Deny => GuardrailOutcome::RateLimited(msg),
                LimitAction::RequireProposal => GuardrailOutcome::RequireProposal(msg),
            }));
        }
    }

    Ok(None)
}

impl Store {
    /// Returns the current global `agent_mode`.
    pub fn agent_mode(&self) -> Result<AgentMode> {
        let conn = self.conn();
        agent_mode_conn(&conn)
    }

    /// Returns the full global `AgentGuardrails` record.
    pub fn agent_guardrails(&self) -> Result<AgentGuardrails> {
        let conn = self.conn();
        let agent_mode = agent_mode_conn(&conn)?;
        let update_time: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![SETTING_AGENT_MODE_UPDATE_TIME],
                |r| r.get(0),
            )
            .optional()?;
        Ok(AgentGuardrails {
            agent_mode,
            update_time,
        })
    }

    /// Updates the global `agent_mode` kill switch.
    pub fn set_agent_mode(&self, mode: AgentMode) -> Result<AgentGuardrails> {
        let now = timefmt::now();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTING_AGENT_MODE, mode.as_str()],
        )?;
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![SETTING_AGENT_MODE_UPDATE_TIME, now],
        )?;
        Ok(AgentGuardrails {
            agent_mode: mode,
            update_time: Some(now),
        })
    }

    /// Fetches per-agent write/delete circuit breakers for `app_id`, if configured.
    pub fn get_agent_write_limits(&self, app_id: &str) -> Result<Option<AgentWriteLimits>> {
        let conn = self.conn();
        get_agent_write_limits_conn(&conn, app_id)
    }

    /// Lists all configured per-agent write-rate circuit breakers.
    pub fn list_agent_write_limits(&self) -> Result<Vec<AgentWriteLimits>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT app_id, max_writes_per_hour, max_deletes_per_day, on_limit, update_time
             FROM agent_write_limits ORDER BY app_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let on_limit_s: String = r.get(3)?;
            Ok(AgentWriteLimits {
                app_id: r.get(0)?,
                max_writes_per_hour: r.get(1)?,
                max_deletes_per_day: r.get(2)?,
                on_limit: LimitAction::parse(&on_limit_s).unwrap_or(LimitAction::RequireProposal),
                update_time: r.get(4)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Creates or replaces per-agent write/delete circuit breakers for `app_id`.
    pub fn set_agent_write_limits(
        &self,
        app_id: &str,
        input: SetAgentWriteLimitsInput,
    ) -> Result<AgentWriteLimits> {
        let conn = self.conn();
        set_agent_write_limits_conn(&conn, app_id, &input)
    }

    /// Clears per-agent write/delete circuit breakers for `app_id`.
    pub fn delete_agent_write_limits(&self, app_id: &str) -> Result<()> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM agent_write_limits WHERE app_id = ?1",
            params![app_id],
        )?;
        Ok(())
    }

    /// Evaluates global kill switch and per-agent velocity circuit breakers.
    pub fn check_agent_guardrails(
        &self,
        actor: &ActorContext,
        is_write: bool,
        is_delete: bool,
    ) -> Result<GuardrailOutcome> {
        let conn = self.conn();
        check_agent_guardrails_conn(&conn, actor, is_write, is_delete)
    }

    /// Rejects immediately with HTTP `503` when `actor.is_agent` and `agent_mode == Paused`.
    pub fn enforce_agent_not_paused(&self, actor: &ActorContext) -> Result<()> {
        if !actor.is_agent {
            return Ok(());
        }
        let outcome = self.check_agent_guardrails(actor, false, false)?;
        let _ = outcome.into_error_if_blocked()?;
        Ok(())
    }
}

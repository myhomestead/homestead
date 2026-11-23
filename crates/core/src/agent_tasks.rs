//! Agent task queue: requests and handoffs waiting for a connected AI assistant.
//!
//! Tasks let a family ask their connected assistant (Claude, ChatGPT, Cursor,
//! Claude Code) over MCP to build a new app, mesh overlapping app schemas, or
//! resolve a Tier 2 breaking schema migration — without configuring an API key.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::store::Store;
use crate::{ids, timefmt, Error, Result};

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS agent_tasks (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,
    title       TEXT NOT NULL,
    detail      TEXT NOT NULL,
    context     TEXT NOT NULL DEFAULT '{}',
    state       TEXT NOT NULL DEFAULT 'open',
    created_by  TEXT NOT NULL,
    claimed_by  TEXT,
    proposal    TEXT,
    create_time TEXT NOT NULL,
    update_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_tasks_by_state ON agent_tasks (state, create_time);
"#;

pub const VALID_KINDS: &[&str] = &[
    "mesh_schemas",
    "schema_migration",
    "build_app",
    "change_app",
    "remix_app",
    "custom",
];
pub const VALID_STATES: &[&str] = &["open", "claimed", "done", "dismissed"];

const MAX_TITLE_CHARS: usize = 200;
const MAX_DETAIL_CHARS: usize = 8000;

/// One task queued for a connected AI assistant.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentTask {
    pub path: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub context: Value,
    pub state: String,
    pub created_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claimed_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
    pub create_time: String,
    pub update_time: String,
}

fn strip_id(raw: &str) -> &str {
    raw.trim().strip_prefix("agent-tasks/").unwrap_or(raw.trim())
}

fn validate_kind(kind: &str) -> Result<()> {
    if VALID_KINDS.contains(&kind) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "unknown agent task kind \"{kind}\"; expected one of {}",
            VALID_KINDS.join(", ")
        )))
    }
}

fn validate_state(state: &str) -> Result<()> {
    if VALID_STATES.contains(&state) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "unknown agent task state \"{state}\"; expected one of {}",
            VALID_STATES.join(", ")
        )))
    }
}

fn normalize_proposal(raw: Option<&str>) -> Result<Option<String>> {
    let Some(p) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let pid = p.strip_prefix("proposals/").unwrap_or(p);
    ids::validate(pid)?;
    Ok(Some(format!("proposals/{pid}")))
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentTask> {
    let id: String = row.get(0)?;
    let ctx_raw: String = row.get(4)?;
    let context = serde_json::from_str(&ctx_raw).unwrap_or_else(|_| json!({}));
    Ok(AgentTask {
        path: format!("agent-tasks/{id}"),
        id,
        kind: row.get(1)?,
        title: row.get(2)?,
        detail: row.get(3)?,
        context,
        state: row.get(5)?,
        created_by: row.get(6)?,
        claimed_by: row.get(7)?,
        proposal: row.get(8)?,
        create_time: row.get(9)?,
        update_time: row.get(10)?,
    })
}

impl Store {
    /// Creates an open agent task queued for a connected AI assistant.
    pub fn create_agent_task(
        &self,
        kind: &str,
        title: &str,
        detail: &str,
        context: Value,
        actor: &str,
    ) -> Result<AgentTask> {
        validate_kind(kind)?;
        let title = title.trim();
        if title.is_empty() {
            return Err(Error::invalid("title is required"));
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(Error::invalid(format!(
                "title must be at most {MAX_TITLE_CHARS} characters"
            )));
        }
        let detail = detail.trim();
        if detail.chars().count() > MAX_DETAIL_CHARS {
            return Err(Error::invalid(format!(
                "detail must be at most {MAX_DETAIL_CHARS} characters"
            )));
        }
        let context = if context.is_null() {
            json!({})
        } else if context.is_object() {
            context
        } else {
            return Err(Error::invalid("context must be a JSON object"));
        };
        let actor = actor.trim();
        if actor.is_empty() {
            return Err(Error::invalid("actor is required"));
        }

        let id = ids::generate("at");
        let now = timefmt::now();
        let ctx_str =
            serde_json::to_string(&context).map_err(|e| Error::Internal(e.to_string()))?;

        let conn = self.conn();
        conn.execute(
            "INSERT INTO agent_tasks (id, kind, title, detail, context, state, created_by, claimed_by, proposal, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, NULL, NULL, ?7, ?7)",
            params![id, kind, title, detail, ctx_str, actor, now],
        )?;

        Ok(AgentTask {
            path: format!("agent-tasks/{id}"),
            id,
            kind: kind.to_string(),
            title: title.to_string(),
            detail: detail.to_string(),
            context,
            state: "open".to_string(),
            created_by: actor.to_string(),
            claimed_by: None,
            proposal: None,
            create_time: now.clone(),
            update_time: now,
        })
    }

    /// Lists agent tasks, optionally filtered by state (`open`, `claimed`, `done`, `dismissed`),
    /// newest first.
    pub fn agent_tasks(&self, state: Option<&str>) -> Result<Vec<AgentTask>> {
        if let Some(s) = state {
            validate_state(s)?;
        }
        let conn = self.conn();
        let mut out = Vec::new();
        if let Some(s) = state {
            let mut stmt = conn.prepare(
                "SELECT id, kind, title, detail, context, state, created_by, claimed_by, proposal, create_time, update_time
                 FROM agent_tasks
                 WHERE state = ?1
                 ORDER BY create_time DESC, id DESC",
            )?;
            for row in stmt.query_map([s], row_to_task)? {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, kind, title, detail, context, state, created_by, claimed_by, proposal, create_time, update_time
                 FROM agent_tasks
                 ORDER BY create_time DESC, id DESC",
            )?;
            for row in stmt.query_map([], row_to_task)? {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// Fetches one agent task by id (or `agent-tasks/{id}`).
    pub fn agent_task(&self, id: &str) -> Result<AgentTask> {
        let id = strip_id(id);
        let conn = self.conn();
        conn.query_row(
            "SELECT id, kind, title, detail, context, state, created_by, claimed_by, proposal, create_time, update_time
             FROM agent_tasks
             WHERE id = ?1",
            [id],
            row_to_task,
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("agent-tasks/{id} not found")))
    }

    /// Marks an `open` task as `claimed` by `actor`.
    pub fn claim_agent_task(&self, id: &str, actor: &str) -> Result<AgentTask> {
        let id = strip_id(id);
        let actor = actor.trim();
        if actor.is_empty() {
            return Err(Error::invalid("actor is required"));
        }
        let cur = self.agent_task(id)?;
        if cur.state != "open" {
            return Err(Error::invalid(format!(
                "agent task {id} is already {}; only open tasks can be claimed",
                cur.state
            )));
        }
        let now = timefmt::now();
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE agent_tasks
             SET state = 'claimed', claimed_by = ?1, update_time = ?2
             WHERE id = ?3 AND state = 'open'",
            params![actor, now, id],
        )?;
        if updated == 0 {
            return Err(Error::invalid(format!(
                "agent task {id} is no longer open"
            )));
        }
        drop(conn);
        self.agent_task(id)
    }

    /// Marks an `open` or `claimed` task as `done`, optionally linking a `proposals/{id}`.
    pub fn complete_agent_task(
        &self,
        id: &str,
        proposal: Option<&str>,
        actor: &str,
    ) -> Result<AgentTask> {
        let id = strip_id(id);
        let actor = actor.trim();
        if actor.is_empty() {
            return Err(Error::invalid("actor is required"));
        }
        let proposal = normalize_proposal(proposal)?;
        let cur = self.agent_task(id)?;
        if !matches!(cur.state.as_str(), "open" | "claimed") {
            return Err(Error::invalid(format!(
                "agent task {id} is already {}; cannot complete",
                cur.state
            )));
        }
        let now = timefmt::now();
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE agent_tasks
             SET state = 'done',
                 claimed_by = COALESCE(claimed_by, ?1),
                 proposal = COALESCE(?2, proposal),
                 update_time = ?3
             WHERE id = ?4 AND state IN ('open', 'claimed')",
            params![actor, proposal, now, id],
        )?;
        if updated == 0 {
            return Err(Error::invalid(format!(
                "agent task {id} can no longer be completed"
            )));
        }
        drop(conn);
        self.agent_task(id)
    }

    /// Marks an `open` or `claimed` task as `dismissed`.
    pub fn dismiss_agent_task(&self, id: &str, _actor: &str) -> Result<AgentTask> {
        let id = strip_id(id);
        let cur = self.agent_task(id)?;
        if !matches!(cur.state.as_str(), "open" | "claimed") {
            return Err(Error::invalid(format!(
                "agent task {id} is already {}; cannot dismiss",
                cur.state
            )));
        }
        let now = timefmt::now();
        let conn = self.conn();
        let updated = conn.execute(
            "UPDATE agent_tasks
             SET state = 'dismissed', update_time = ?1
             WHERE id = ?2 AND state IN ('open', 'claimed')",
            params![now, id],
        )?;
        if updated == 0 {
            return Err(Error::invalid(format!(
                "agent task {id} can no longer be dismissed"
            )));
        }
        drop(conn);
        self.agent_task(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_create_claim_complete_and_filter() {
        let store = Store::open_in_memory().unwrap();

        let created = store
            .create_agent_task(
                "build_app",
                "Build a family recipe book",
                "Keep ingredients and photos organized.",
                json!({"requested_collections": ["recipes"]}),
                "people/sam",
            )
            .unwrap();
        assert!(created.id.starts_with("at"));
        assert_eq!(created.path, format!("agent-tasks/{}", created.id));
        assert_eq!(created.kind, "build_app");
        assert_eq!(created.state, "open");
        assert_eq!(created.created_by, "people/sam");
        assert_eq!(created.claimed_by, None);
        assert_eq!(created.proposal, None);
        assert_eq!(
            created.context,
            json!({"requested_collections": ["recipes"]})
        );

        assert_eq!(store.agent_tasks(Some("open")).unwrap().len(), 1);
        assert_eq!(store.agent_tasks(Some("claimed")).unwrap().len(), 0);

        let claimed = store
            .claim_agent_task(&created.id, "apps/claude-agent")
            .unwrap();
        assert_eq!(claimed.state, "claimed");
        assert_eq!(claimed.claimed_by.as_deref(), Some("apps/claude-agent"));
        assert_eq!(store.agent_tasks(Some("open")).unwrap().len(), 0);
        assert_eq!(store.agent_tasks(Some("claimed")).unwrap().len(), 1);

        // Claiming an already-claimed task fails.
        assert!(store
            .claim_agent_task(&created.id, "apps/other-agent")
            .is_err());

        let done = store
            .complete_agent_task(
                &created.path,
                Some("proposals/pr12345678"),
                "apps/claude-agent",
            )
            .unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(done.proposal.as_deref(), Some("proposals/pr12345678"));
        assert_eq!(store.agent_tasks(Some("done")).unwrap().len(), 1);
        assert_eq!(store.agent_tasks(None).unwrap().len(), 1);

        // Completing or dismissing a done task fails.
        assert!(store
            .complete_agent_task(&created.id, None, "apps/claude-agent")
            .is_err());
        assert!(store
            .dismiss_agent_task(&created.id, "people/admin")
            .is_err());
    }

    #[test]
    fn dismiss_and_validation_rules() {
        let store = Store::open_in_memory().unwrap();

        // Invalid kind & empty title & invalid context rejected.
        assert!(store
            .create_agent_task("nope", "Title", "", json!({}), "people/admin")
            .is_err());
        assert!(store
            .create_agent_task("custom", "   ", "", json!({}), "people/admin")
            .is_err());
        assert!(store
            .create_agent_task("custom", "Title", "", json!(["not-an-object"]), "people/admin")
            .is_err());
        assert!(store.agent_tasks(Some("bogus")).is_err());
        assert!(matches!(
            store.agent_task("atmissing"),
            Err(Error::NotFound(_))
        ));

        let t = store
            .create_agent_task(
                "mesh_schemas",
                "Connect MealPlanner and GroceryGo",
                "",
                Value::Null,
                "people/admin",
            )
            .unwrap();
        assert_eq!(t.context, json!({}));

        let dismissed = store.dismiss_agent_task(&t.id, "people/admin").unwrap();
        assert_eq!(dismissed.state, "dismissed");
        assert_eq!(store.agent_tasks(Some("dismissed")).unwrap().len(), 1);

        // Claiming or completing a dismissed task fails.
        assert!(store.claim_agent_task(&t.id, "apps/agent").is_err());
        assert!(store.complete_agent_task(&t.id, None, "apps/agent").is_err());
    }

    #[test]
    fn complete_directly_from_open_and_survives_backup_restore() {
        let store = Store::open_in_memory().unwrap();
        let t = store
            .create_agent_task(
                "schema_migration",
                "Migrate GroceryGo schema to v2",
                "Field renamed",
                json!({"app_id": "grocery-go", "schema_version": 2}),
                "apps/grocery-go",
            )
            .unwrap();
        let done = store
            .complete_agent_task(&t.id, Some("pr99887766"), "apps/builder")
            .unwrap();
        assert_eq!(done.state, "done");
        assert_eq!(done.claimed_by.as_deref(), Some("apps/builder"));
        assert_eq!(done.proposal.as_deref(), Some("proposals/pr99887766"));

        let open_task = store
            .create_agent_task(
                "custom",
                "Sort vacation photos",
                "Group by year",
                json!({}),
                "people/admin",
            )
            .unwrap();

        // Backup and restore into a fresh store and confirm agent_tasks persist.
        let key = store.create_recovery_key().unwrap();
        let mut buf = Vec::new();
        store.write_backup(&mut buf).unwrap();

        let restored = Store::open_in_memory().unwrap();
        restored.restore_backup(&mut &buf[..], &key).unwrap();
        let tasks = restored.agent_tasks(None).unwrap();
        assert_eq!(tasks.len(), 2);
        let restored_done = restored.agent_task(&t.id).unwrap();
        assert_eq!(restored_done.state, "done");
        assert_eq!(
            restored_done.proposal.as_deref(),
            Some("proposals/pr99887766")
        );
        let restored_open = restored.agent_task(&open_task.id).unwrap();
        assert_eq!(restored_open.state, "open");
    }
}

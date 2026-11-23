# Task 12: Zero-API-Key Agent Onboarding, Local Model Detection & Agent Task Queue

Status: Pending
Depends on: [Task 06](./06-agent-meshing-and-bridges.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Make connecting and using AI agents with Homestead effortless for non-technical users **without requiring a developer API key**:
1. Provide guided, zero-terminal onboarding for connecting existing consumer AI assistants (Claude, ChatGPT, Cursor, Claude Code) via Homestead's OAuth 2.1 MCP server.
2. Add an **Agent Task Queue** (`agent_tasks`) so Homestead can hand off schema meshing, breaking migrations, and user app requests to whichever AI assistant the family connected—complete with 1-click prompt handoff.
3. Auto-detect local models (Ollama & LM Studio) on the home computer with a 1-click dropdown instead of manual URL/model typing, and tuck manual API keys into an optional collapsed section.

## Why
Most families already have Claude, ChatGPT, or Gemini—asking them to open an API billing console and paste a key is a non-starter. An MCP Agent Task Queue lets Homestead delegate smart reasoning (meshing two apps, migrating a breaking schema, or building a requested app) directly to the assistant they already use, with zero extra accounts or billing.

## Changes Required

### 1. Agent Task Queue (`crates/core/src/agent_tasks.rs` — new module)
- SQLite table:
  ```sql
  CREATE TABLE IF NOT EXISTS agent_tasks (
      id          TEXT PRIMARY KEY,
      kind        TEXT NOT NULL, -- 'mesh_schemas' | 'schema_migration' | 'build_app' | 'custom'
      title       TEXT NOT NULL,
      detail      TEXT NOT NULL,
      context     TEXT NOT NULL DEFAULT '{}', -- structured JSON (app ids, collection names, diff, etc.)
      state       TEXT NOT NULL DEFAULT 'open', -- 'open' | 'claimed' | 'done' | 'dismissed'
      created_by  TEXT NOT NULL,
      claimed_by  TEXT,
      proposal    TEXT,          -- optional linked 'proposals/{id}'
      create_time TEXT NOT NULL,
      update_time TEXT NOT NULL
  );
  ```
- `Store` methods:
  - `create_agent_task(kind, title, detail, context, actor) -> Result<AgentTask>`
  - `agent_tasks(state: Option<&str>) -> Result<Vec<AgentTask>>`
  - `claim_agent_task(id, actor) -> Result<AgentTask>`
  - `complete_agent_task(id, proposal: Option<&str>, actor) -> Result<AgentTask>`
  - `dismiss_agent_task(id, actor) -> Result<AgentTask>`
- Automatically create an open `AgentTask` when:
  - A breaking schema evolution (`Tier 2`) occurs on `:syncSchema` (kind: `schema_migration`).
  - A native/bundled app has a non-trivial schema overlap and the admin clicks **"Ask my AI assistant to connect them"** (kind: `mesh_schemas`).
  - A family member or admin submits an app/meshing request in the console (kind: `build_app` / `custom`).

### 2. Hub API & MCP Tools (`crates/hub/src/mcp.rs`, `crates/hub/src/steward.rs`, `crates/hub/src/lib.rs`)
- **HTTP API:**
  - `GET /v1/agent-tasks` (admins & connected build agents)
  - `POST /v1/agent-tasks` (admins & members, for requesting a new app or meshing two apps!)
  - `POST /v1/agent-tasks/{id}:dismiss` (admins)
- **MCP tools** (in `crates/hub/src/mcp.rs`):
  - `list_agent_tasks`: returns open tasks waiting for an assistant (with full schema/diff context).
  - `claim_agent_task`: marks a task as in-progress by the connected agent.
  - `complete_agent_task`: links the submitted `proposals/{id}` and marks the task done.
- **Local Model Auto-Detection** (`GET /v1/homestead/steward-models`, admins only):
  - Probes local OpenAI/Ollama endpoints on loopback only with a short timeout (1.5s):
    - Ollama: `http://127.0.0.1:11434/api/tags`
    - LM Studio: `http://127.0.0.1:1234/v1/models`
  - Returns `{ "providers": [{ "name": "Ollama", "url": "http://127.0.0.1:11434", "models": [...] }, ...] }` (mockable base URL for tests!).
  - Never touches external networks.

### 3. Console UI (`crates/hub/console/app.js`)
- **Dedicated "AI assistants" setup card** (accessible from Settings → Agents and Home):
  - Clean cards for **Claude**, **ChatGPT**, **Cursor**, and **Claude Code / CLI** with 1-click copy of `{homestead}/mcp` and plain-language 3-step instructions (no API key needed!).
  - Lists active connected assistants with 1-click **Disconnect**.
- **Agent Tasks section (in `#/apps` / `#/proposals` / `#/settings`):**
  - Lets admins/members type a plain-English request (e.g. *"Build a family recipe book"* or *"Connect MealPlanner to GroceryGo"*).
  - For every open Agent Task (including breaking schema migrations & schema overlap handoffs), shows a 1-click **"Copy prompt for your AI assistant"** button that copies a tailored prompt pointing the assistant at `list_agent_tasks` over MCP!
- **Steward Model Picker (in `#/settings`):**
  - Calls `GET /v1/homestead/steward-models`: if Ollama or LM Studio is detected locally, shows a 1-click model dropdown (*"Detected on this computer — no API key needed"*).
  - Tucks the Anthropic API key fields inside a collapsible `<details>` (*"Advanced: use an API key instead"*).

## Acceptance Criteria
- A user with zero API keys can queue an app/meshing task in Homestead, copy the generated prompt, and an MCP agent can discover it via `list_agent_tasks`, claim it, submit a Proposal, and mark it complete via `complete_agent_task`.
- `GET /v1/homestead/steward-models` discovers models from a local mock Ollama/LM Studio HTTP server and returns an empty list cleanly (no hang) when neither is running.
- Breaking schema evolutions automatically queue an `agent_tasks` entry so a connected assistant can immediately help resolve them.

## Tests
- Core unit tests in `crates/core/src/agent_tasks.rs` for task lifecycle (`create`, `claim`, `complete`, `dismiss`).
- Hub integration tests in `crates/hub/tests/api.rs`:
  - Full MCP flow: member creates an agent task → connected MCP agent calls `list_agent_tasks`, `claim_agent_task`, submits a proposal, calls `complete_agent_task`.
  - `GET /v1/homestead/steward-models` against a local mock Ollama server.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

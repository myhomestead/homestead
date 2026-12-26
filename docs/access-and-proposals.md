# Unified Access Policy, AEP-151 Operations, and Proposals

This document specifies **Homestead's generic tri-state authorization engine**, its **AEP-151 Long-Running Operations (`operations/{id}`)** runtime, and its **human-in-the-loop Proposals (`proposals/{id}`)** system.

---

## 1. Core Architectural Thesis

Traditional backends (relational RLS, document rules, REST BaaS platforms) model authorization as a **binary** check: `Allow` or `Deny`.

An agentic database needs a **tri-state** authorization check:

```rust
pub enum Decision {
    /// Execute immediately and return 200 OK with the resulting resource.
    Allow,
    /// Stage as a Proposal linked to an AEP-151 Operation and return 202 Accepted.
    RequireProposal { reason: String },
    /// Reject with 403 Forbidden (cannot execute and cannot propose).
    Deny { reason: String },
}
```

Unifying access control and proposals behind one `evaluate(...) -> Decision` function gives us three properties:

1. **Zero policy drift:** Capabilities (scopes) and per-collection rules compose via a single lattice:
   $$\text{EffectiveDecision} = \min(\text{ScopeDecision},\; \text{CollectionPolicyDecision})$$
   where $\text{Deny} < \text{RequireProposal} < \text{Allow}$.
2. **AEP-151 native:** A gated write returns a standard **AEP-151 Long-Running Operation** (`202 Accepted`, `done: false`) that stays ongoing until a human approves (`done: true`, `response: <Resource>`) or rejects (`done: true`, `error: <ProblemDetails>`) the linked `Proposal`, or until the caller cancels it (`POST /v1/operations/{id}:cancel`).
3. **Domain-agnostic by default:** Homestead owns the generic policy evaluator (actor attributes, scopes, per-collection CEL rules, AEP-151 Operations, and Proposals) with no hardcoded domain roles.

---

## 2. Actor Identity Model (`ActorContext`)

Authorization never relies on spoofable headers like `User-Agent`. Instead, every authenticated request resolves to a server-verified `ActorContext`:

```rust
pub struct ActorContext {
    /// "person" | "app" | "agent" | "share"
    pub kind: ActorKind,
    /// Canonical principal path, e.g. "users/alex", "superusers/alex", or "apps/claude-code"
    pub path: String,
    /// Bare identifier, e.g. "alex" or "claude-code"
    pub id: String,
    /// Acting user path if acting directly or on behalf of a user ("users/alex" or "superusers/alex")
    pub person: Option<String>,
    /// Person role ("admin" | "member" | "guest") if known
    pub role: Option<String>,
    /// Granted capability scopes (for apps/agents)
    pub scopes: Vec<String>,
    /// True ONLY for direct human sessions (Passkey, desktop local-key, claimed device)
    pub is_human: bool,
    /// True for MCP requests, OAuth agent_connections, or tokens marked kind="agent"
    pub is_agent: bool,
}
```

### v1 Agent Classification Rules (Simple & Bypass-Proof)
1. **Every request to `POST /mcp`** sets `is_agent = true` (even if invoked with a regular token).
2. **Any OAuth 2.1 token backed by `agent_connections`** (`Store::is_agent_connection(app_id)`) sets `kind = Agent, is_agent = true` on **both** `/mcp` and REST `/v1/*` — so an MCP agent cannot bypass guardrails by calling `DELETE /v1/...` directly with the same Bearer token.
3. **Static API tokens** (`homestead token create` / `#/tokens`) carry an explicit `client_kind` column on `apps` (`"app"` or `"agent"`, default `"app"` for installed Homestead UI apps and selectable when creating API tokens).
4. **Direct human sessions** (`Principal::Person`: WebAuthn Passkey `session`, local desktop key, claimed invite `device`) have `kind = Person, is_human = true, is_agent = false`.
5. **External / OAuth web apps** (`client_kind = "app"`) have `kind = App, is_human = false, is_agent = false`, with `person` and `role` populated from the signed-in user when acting on behalf of a user. Headless autonomous workers or agents without a signed-in user (`person: None`) carry `is_agent = true` when configured as an agent principal.

Because CEL rules evaluate `actor.is_agent`, `actor.is_human`, and `actor.kind`, richer attestation or multi-tenant identity models can be swapped in later without breaking any collection policy rules.

---

## 3. Generic Homestead Policy Engine (`crates/core/src/policy.rs`)

### 3.1 Scopes (`read` | `propose` | `extend` | `write`)

Every scope string follows `<target>:<level>`:

| Scope | Read | Mutate (`create`/`update`/`delete`/`link`) |
| --- | --- | --- |
| *(absent)* | `Deny` | `Deny` |
| `<coll>:read` | `Allow` | `Deny` |
| `<coll>:propose` | `Allow` | **`RequireProposal`** |
| `<coll>:extend` | `Allow` | `Allow` on `ext.<app>` only; `Deny` on core fields |
| `<coll>:write` | `Allow` | `Allow` *(may be downgraded by collection rules)* |

Supported special targets:
- `*:<level>` — wildcard across collections (subject to collection rules)
- `blobs:read | blobs:propose | blobs:write` — blob read, delete-proposal, or upload/delete
- `schema:read | schema:propose | schema:write` — inspect schemas, propose schema changes, or mutate schemas directly

### 3.2 Per-Collection CEL Policy (`CollectionPolicy`)

Each collection in SQLite (`collections.policy` JSON column, optional on `Collection` struct) stores a `CollectionPolicy`:

```json
{
  "read": {
    "allow": "actor.role == \"admin\" || record.owner == \"household\" || record.owner == actor.person"
  },
  "create": {
    "allow": "actor.role == \"admin\" || actor.role == \"member\" || actor.kind == \"app\" || actor.kind == \"agent\"",
    "require_proposal": "actor.is_agent && input.total.amount > 100"
  },
  "update": {
    "allow": "actor.role == \"admin\" || record.owner == \"household\" || record.owner == actor.person",
    "require_proposal": "actor.is_agent && changed_fields.contains(\"total\")"
  },
  "delete": {
    "allow": "actor.role == \"admin\" || record.owner == \"household\" || record.owner == actor.person",
    "require_proposal": "actor.is_agent"
  }
}
```

#### Policy CEL Dialect (extending `crates/core/src/filter.rs`)
Reuses our safe, loop-free, bounded-depth CEL parser with policy-specific extensions:
- **Context roots:**
  - `actor.*`: `kind`, `id`, `path`, `person`, `role`, `is_human`, `is_agent`
  - `record.*`: existing record envelope & fields (on `read`, `update`, `delete`)
  - `input.*`: incoming create body or update merge-patch (on `create`, `update`)
  - `changed_fields`: list of top-level field names modified by an `update` patch
- **Operators & Functions:**
  - Comparisons: `==`, `!=`, `<`, `<=`, `>`, `>=` (supports path-to-literal **and** path-to-path such as `record.owner == actor.person`)
  - Boolean logic: `&&`, `||`, `!`, parentheses, bare boolean paths (`actor.is_agent`, `!actor.is_human`)
  - Membership: `changed_fields.contains("email")`, `actor.role in ["admin", "member"]`
  - Timestamps: `timestamp("2026-01-01T00:00:00Z")`
- **Validation:** Every rule string is parsed & type-checked at `POST /v1/types` and `PATCH /v1/types/{name}` time — malformed CEL is rejected with `400 InvalidArgument`.

#### Evaluation Order
1. **Scope check** (for `App` / `Agent` / `Share`):
   - Missing scope → `Deny`
   - `:propose` scope → `ScopeDecision = RequireProposal("scope <coll>:propose")`
   - `:write` scope → `ScopeDecision = Allow`
2. **Collection `allow` CEL rule** (if set; otherwise edition default):
   - Evaluates to `false` → `Deny`
3. **Collection `require_proposal` CEL rule** (for mutating verbs only):
   - Direct human `Admin` sessions (`actor.is_human && actor.role == "admin"`) bypass `require_proposal` unless the rule explicitly references `actor.role == "admin"`.
   - Evaluates to `true` → `PolicyDecision = RequireProposal("policy rule: <expr>")`
   - Otherwise → `PolicyDecision = Allow`
4. **Combine:** `min(ScopeDecision, PolicyDecision)`.

#### List Query Enforcement (`GET /v1/{collection}`)
- If a collection uses the default owner rule, SQLite filters via indexed `owner IN (...)` (zero overhead).
- If a collection defines a custom `read.allow` CEL rule, `Store::list` evaluates the CEL expression per candidate row during pagination so unreadable records are **never** returned and never leak existence.

### 3.3 Default Collection Policies

- **Default for new collections:**
  - `read` / `create` / `update` / `delete`: `allow` for Superusers, authenticated owners, and scoped Apps/Agents within visible owners (`groups/*`, `users/*`, `apps/*`, or explicit grants).
  - **Agent-safe guardrail:** `delete.require_proposal = "actor.is_agent"` by default — even an agent granted `<coll>:write` cannot silently delete records unless a superuser explicitly clears that guardrail.
  - Built-in `users` collection: users can read their own record (`actor.path == record.path`); superusers manage user records.

---

## 4. AEP-151 Long-Running Operations (`operations/{id}`)

### 4.1 SQLite Schema

```sql
CREATE TABLE IF NOT EXISTS operations (
    id          TEXT PRIMARY KEY,
    kind        TEXT NOT NULL,          -- "proposal_approval" | "ai_enrichment" | ...
    actor       TEXT NOT NULL,          -- principal path that initiated the operation
    done        INTEGER NOT NULL DEFAULT 0,
    metadata    TEXT NOT NULL DEFAULT '{}',
    response    TEXT,                   -- JSON payload when done=1 and succeeded
    error       TEXT,                   -- RFC 9457 ProblemDetails JSON when done=1 and failed/rejected/cancelled
    proposal_id TEXT,                   -- FK to proposals(id) when kind="proposal_approval"
    create_time TEXT NOT NULL,
    update_time TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS operations_by_actor ON operations (actor, create_time DESC);
CREATE INDEX IF NOT EXISTS operations_by_proposal ON operations (proposal_id);
```

### 4.2 JSON Representation (AEP-151 + AEP-122 `path`)

```json
{
  "path": "operations/op_9f3k2m",
  "id": "op_9f3k2m",
  "done": false,
  "metadata": {
    "kind": "proposal_approval",
    "proposal": "proposals/pr_8a1b",
    "actor": "apps/claude-code",
    "reason": "policy rule: actor.is_agent",
    "create_time": "2026-12-19T20:10:00Z",
    "update_time": "2026-12-19T20:10:00Z"
  }
}
```

Once `done: true`, exactly one of `response` or `error` is present:
- On approval: `"response": <Resource | { "results": [...] } | { "deleted": true, ... }>`
- On rejection / cancellation / expiration: `"error": { "type": "about:blank", "title": "...", "status": 403|408|499, "detail": "..." }`

### 4.3 HTTP Endpoints & Visibility

| Method | Route | Behavior |
| --- | --- | --- |
| `GET` | `/v1/operations` | List operations (`?done=false\|true&max_page_size=50`). Admins see all; agents/apps/members see **only their own** (`actor == who.path()`). |
| `GET` | `/v1/operations/{id}` | Poll operation state. Returns `404` if caller is neither an Admin nor the initiating actor. |
| `POST` | `/v1/operations/{id}:cancel` | Initiating actor or Admin cancels an in-progress operation (`done: false`). Marks linked `Proposal` as `cancelled` and flips `Operation` to `done: true` with cancelled `error`. |

Every Operation transition also appends a change event (`collection: "operations"`, `path: "operations/{id}"`) to `/v1/changes`, enabling instant wakeup in `hs.operations.wait(...)` without tight polling.

### 4.4 Standard Endpoint Behavior (`200` vs `202`)

On mutating standard endpoints (`POST /v1/{coll}`, `PATCH /v1/{coll}/{id}`, `DELETE /v1/{coll}/{id}`, `POST /v1/{coll}/{id}:undelete`, `POST /v1/links`, `DELETE /v1/links`, `POST/PATCH/DELETE /v1/types...`, `DELETE /v1/blobs/{id}`):

- `Decision::Allow` → executes immediately and returns **`200 OK`** with the Resource.
- `Decision::RequireProposal { reason }` → creates a 1-change `Proposal` + linked `Operation` and returns **`202 Accepted`** with the AEP-151 `Operation` JSON (and `Location: /v1/operations/{id}`).
- `Decision::Deny { reason }` → returns **`403 Forbidden`** with RFC 9457 Problem Details.

OpenAPI 3.1 (`/v1/openapi.json`) documents **both** `200` (`$ref: "#/components/schemas/<Type>"`) and `202` (`$ref: "#/components/schemas/Operation"`) with `x-aep-long-running-operation` metadata on every mutating endpoint.

---

## 5. Proposals Engine (`proposals/{id}`)

### 5.1 Supported Mutation Types (`ProposalChange`)

One unified `Proposal` can carry 1 to 100 atomic changes of any type:

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ProposalChange {
    RecordCreate {
        collection: String,
        id: Option<String>,
        body: Value,
    },
    RecordUpdate {
        path: String,
        patch: Value,
        base_etag: Option<String>,
    },
    RecordDelete {
        path: String,
        base_etag: Option<String>,
    },
    RecordUndelete {
        path: String,
        base_etag: Option<String>,
    },
    LinkCreate {
        from_path: String,
        relation: String,
        to_path: String,
    },
    LinkDelete {
        from_path: String,
        relation: String,
        to_path: String,
    },
    SchemaCreate {
        spec: Collection,
    },
    SchemaUpdate {
        name: String,
        patch: Value,
    },
    SchemaDelete {
        name: String,
        #[serde(default)]
        force: bool,
    },
    BlobDelete {
        path: String,
    },
}
```

**Intra-batch references (`$ref:0`):** Inside a multi-op proposal (`POST /v1/proposals`), a later `LinkCreate` or `Reference` field may use `"$ref:0"` to point to the resource path produced by `changes[0]` — resolved automatically during the atomic `:approve` transaction.

### 5.2 SQLite Schema

```sql
CREATE TABLE IF NOT EXISTS proposals (
    id                 TEXT PRIMARY KEY,
    operation_id       TEXT NOT NULL UNIQUE,
    status             TEXT NOT NULL,          -- "pending" | "approved" | "rejected" | "cancelled" | "expired"
    title              TEXT NOT NULL DEFAULT '',
    reason             TEXT NOT NULL DEFAULT '',
    policy_reason      TEXT NOT NULL DEFAULT '',
    derived_from       TEXT NOT NULL DEFAULT '[]', -- JSON array of source AEP-122 paths (blobs/records)
    changes            TEXT NOT NULL,          -- JSON array of ProposalChange
    proposed_by        TEXT NOT NULL,          -- actor.path
    acting_person      TEXT,                   -- optional users/{id} or superusers/{id}
    target_owner       TEXT NOT NULL DEFAULT 'household', -- "household" | "groups/{id}" | "users/{id}" | "system"
    decided_by         TEXT,
    decision_note      TEXT,
    edited_by_approver INTEGER NOT NULL DEFAULT 0,
    create_time        TEXT NOT NULL,
    update_time        TEXT NOT NULL,
    expire_time        TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS proposals_by_status ON proposals (status, create_time DESC);
CREATE INDEX IF NOT EXISTS proposals_by_proposer ON proposals (proposed_by, status);
```

### 5.3 HTTP Endpoints

| Method | Route | Who | Behavior |
| --- | --- | --- | --- |
| `GET` | `/v1/proposals` | Admin / Owner / Proposer / `proposals:read` | List proposals (`?status=pending&max_page_size=50`). Admins and apps with `proposals:read` or `proposals:decide` see all non-private proposals; Members see proposals targeting their own private records; Agents see **only their own** proposals. |
| `POST` | `/v1/proposals` | Any caller with `propose` or `write` on every target | Submit an explicit multi-op batch proposal (`{ title, reason, derived_from, changes }`). Returns **`202 Accepted`** with the linked AEP-151 `Operation`. |
| `GET` | `/v1/proposals/{id}` | Authorized viewer | Fetch proposal details plus live current snapshots for any `RecordUpdate`/`RecordDelete` targets so the UI can render exact diffs. |
| `POST` | `/v1/proposals/{id}:approve` | **Human (`Superuser` / `User`) or non-agent app with `proposals:decide`** | Validates authority + `base_etag`s (`412` on conflict unless `force: true`), optionally merges inline `edits` (`{ edits?: ProposalChange[], note?: string, force?: boolean }`), applies all changes in **one SQLite transaction**, stamps `proposed_by`, `approved_by`, `proposal_id`, and `edited_by_approver`, and completes `operations/{operation_id}` with `done: true, response: ...`. |
| `POST` | `/v1/proposals/{id}:reject` | **Human (`Superuser` / `User`) or non-agent app with `proposals:decide`** | Marks proposal `rejected` with optional `{ reason }` and completes `operations/{operation_id}` with `done: true, error: { status: 403, title: "Proposal rejected", detail }`. |

Every proposal lifecycle transition (`pending` → `approved` / `rejected` / `cancelled` / `expired`) also appends a change event (`collection: "proposals"`, `path: "proposals/{id}"`) to `/v1/changes` and `/v1/changes:stream?collections=proposals`, filtered by the same visibility rules as `GET /v1/proposals`.

### 5.4 Security Invariants & Limits

1. **Agents can never approve or reject:** Agent tokens (`client_kind = "agent"`, MCP tokens, OAuth `agent_connections`, device-flow agents) and apps without explicit `proposals:decide` are unconditionally rejected (`403`) on `:approve` and `:reject` in `crates/core`. `proposals:decide` never matches `*:*` wildcards, cannot be granted to `client_kind = "agent"`, and cannot be used by an app to self-approve its own proposal.
2. **Approval authority:**
   - Schema changes (`SchemaCreate`/`SchemaUpdate`/`SchemaDelete`): `Superuser` or non-agent app with `proposals:decide`.
   - Private records (`owner == "users/sam"`): strictly `users/sam` (never apps or other users).
   - Household/shared records (`owner == "household"` or `groups/*`): `Superuser` or non-agent app with `proposals:decide`.
   - Mixed-owner batches are rejected at proposal creation (`400 InvalidArgument`) so every proposal has one clear approver boundary.
3. **Runaway-agent cap:** Max **50** `pending` proposals per `proposed_by` principal (`429 ResourceExhausted`).
4. **Automatic expiration:** Default **14-day TTL** (`expire_time`). Lazily swept on list/get/approve (and periodic background sweep), flipping expired proposals to `expired` and their linked `Operation` to `done: true` with `error.status = 408`.
5. **1-click Undo:** Every write applied by `:approve` logs `actor = proposed_by` (plus metadata `approved_by` and `proposal_id`), so both per-agent `:undoChanges` and proposal-level undo work cleanly.

---

## 6. Client SDK, MCP, and Data UI Integration

### 6.1 JS/TS Client SDK (`@myhomestead/sdk`)
- **Option B (`202` returns `Operation` directly):**
  - `hs.isOperation(val)` TypeScript type guard (`val && typeof val.path === "string" && val.path.startsWith("operations/") && typeof val.done === "boolean"`).
  - Standard mutations (`create`, `update`, `delete`, `undelete`, `links.create/delete`, `schemas.create/update/delete`, `blobs.delete`) return `T | Operation<T>` — and accept optional `{ wait?: boolean, timeoutMs?: number, signal?: AbortSignal }` to automatically await `hs.operations.wait(op.path)` and unwrap `op.response`!
- **New SDK namespaces:**
  - `hs.operations.list(opts?)`, `hs.operations.get(path)`, `hs.operations.wait(path, opts?)` (subscribes to `/v1/changes` with fallback polling), `hs.operations.cancel(path)`
  - `hs.proposals.list(opts?)`, `hs.proposals.get(path)`, `hs.proposals.create(input)` (returns `Operation`), `hs.proposals.approve(path, opts?)`, `hs.proposals.reject(path, opts?)`

### 6.2 MCP Tools (`POST /mcp`)
- Existing mutating tools (`create_record`, `update_record`, `create_schema`, `update_schema`, `delete_schema`) + new `delete_record` automatically run with `actor.is_agent = true` and return the AEP-151 `Operation` JSON when gated (`202`), clearly indicating `done: false` and the `proposal` path.
- New MCP tools:
  - `propose_changes` — submit a multi-op atomic proposal with `title`, `reason`, and `derived_from`
  - `list_operations` / `get_operation` / `cancel_operation` — inspect or withdraw pending operations

### 6.3 Console / Data UI (`web/src/console/`)
- **Review Inbox (`#/inbox`)** with live pending badge in the sidebar:
  - Renders each pending proposal card with proposer badge, `reason`, clickable `derived_from` blob previews, field-level before/after diffs, inline edit-before-approve, and **Approve** / **Reject** buttons.
- **Collection Policy Editor** inside `CollectionSchemaDialog` / Collection Settings:
  - 1-click presets (*"Require approval for agent deletes"*, *"Require approval for all agent writes"*, *"Admin-only writes"*) plus raw CEL editor with live validation.
- **4-Level Scope Picker** (`None` / `Read` / `Propose` / `Write`) in `TokensView` and `AiAgentsView`, plus `proposals:read` and `proposals:decide` (non-agent apps only) under Platform services.

### 6.4 CLI, macOS App, and Slack Approvals
- **CLI (`homestead proposal`):** `homestead proposal list|get|approve|reject` for terminal review and scripting.
- **macOS Menu-Bar App (`desktop-macos/`):** Subscribes to `/v1/changes:stream?collections=proposals`, shows a live menu-bar pending count with inline Approve/Reject cards, and posts native macOS notifications with **Approve**, **Reject**, and **Review in Console** actions.
- **Slack Bot ([`integrations/slack/`](../integrations/slack/README.md)):** Socket Mode approval bot authenticated with a least-privilege non-agent `proposals:read,proposals:decide` token that posts Block Kit diff cards and keeps them synced bi-directionally across Console, Mac App, CLI, and Slack.


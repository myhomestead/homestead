# Homestead Lifecycle Hooks, Custom Actions & Workers

> **Status:** Approved Design Specification
> **Scope:** Language-agnostic custom code execution across CRUD object lifecycles (`before_*` / `after_*`), typed Custom Actions (`:{action}`), Pull Workers and Direct HTTP transports, transactional outbox durability, and unified REST / SDK / CLI / MCP exposure.

---

## 1. Goals & Design Principles

Homestead is a single-binary, AI-native AEP backend. Applications and agents need custom business logic both **inside standard CRUD lifecycles** (validation, computed/enriched fields, external checks, approval escalation, post-commit side effects) and as **explicit domain verbs** (e.g., `invoices/{id}:void`, `orders:reconcile`).

This design follows six core principles:

1. **Zero embedded VM in Homestead:** `homestead` never executes untrusted user code in-process. Custom logic runs in external processes or serverless HTTP endpoints over a tiny, standard **HTTP + JSON** protocol—working identically in TypeScript, Python, Go, Rust, Ruby, or plain `curl`.
2. **One runtime contract, two transports:** Both **Pull Workers** (outbound long-poll/SSE connections requiring no public URL or tunnel) and **Direct HTTP** endpoints (serverless / edge functions with HMAC-SHA256 signatures) share the exact same JSON invocation and decision schema.
3. **Uniform across every client surface:** Every CRUD write from REST, SDK, CLI, and MCP (`create_record`, `update_record`, `delete_record`) flows through the same `ops::*_or_propose` pipeline, so lifecycle hooks enforce identical invariants for humans, apps, and AI agents.
4. **Kubernetes-style Admission + Transactional Outbox:**
   - Synchronous `before_*` hooks run *outside* the SQLite write lock with bounded timeouts, explicit failure policies (`fail_closed` | `fail_open`), and four structured decisions (`allow`, `mutate`, `reject`, `require_proposal`).
   - Asynchronous `after_*` hooks are enqueued inside the **same SQLite transaction** as the record mutation, guaranteeing at-least-once durable delivery with leases, retries, exponential backoff, and a dead-letter queue.
5. **Self-describing for humans and AI agents:** Hooks and actions are durable AEP resources (`/v1/hooks`, `/v1/actions`, `/v1/workers`), surfaced in `GET /v1/types/{collection}`, OpenAPI 3.1, `POST /v1/policies:explain`, and MCP `tools/list`.
6. **Agentic security by default:** Only `superusers` (never `is_agent == true`) can manage workers, hooks, or actions. Invocations receive short-lived, least-privilege tokens—never blanket superuser credentials—and carry recursion metadata to prevent infinite trigger loops.

> **Zero embedded VM:** `crates/homestead` stays completely free of embedded JS runtimes (`oxc`, `rquickjs`). Custom logic runs either in-process via Rust's `Homestead::builder` traits or out-of-process over Pull Workers and signed HTTP webhooks.

---

## 2. CRUD Write Pipeline

Every record write (`create`, `update`, `delete`) passes through one deterministic pipeline in `crates/server/src/ops.rs`:

```text
Caller (REST / SDK / CLI / MCP)
  │
  ▼
1. Auth & Permissions v2 (CEL)
     • Evaluates `allow` / `deny` / `require_proposal`
     • Checks recursion depth limit (`trigger_depth <= max_trigger_depth`)
  │
  ▼
2. Schema Validation (Pass 1)
     • Validates caller payload shape & field types against collection schema
  │
  ▼
3. Synchronous `before_*` Hooks (ordered by `priority ASC, id ASC`)
     • Filters enabled hooks matching (collection, event, filter_cel, loop rules)
     • Dispatches via Pull Worker or Direct HTTP with bounded `timeout_ms`
     • Each hook returns ONE structured decision:
         - `allow`            → continue unchanged
         - `mutate`           → apply RFC 7396 JSON Merge Patch to `next`
         - `reject`           → abort immediately with RFC 9457 Problem Details
         - `require_proposal` → mark write as needing human approval (records reason)
     • If any hook returned `mutate`, re-run Schema Validation (Pass 2)
  │
  ▼
4. Proposal Gate
     • Triggered if CEL policy OR any `before_*` hook returned `require_proposal`
     • Creates a `Proposal` + AEP-151 `Operation` (`done: false`) storing the
       *final mutated payload* and `base_etag` (for updates/deletes)
     • Returns `202 Accepted` with `Operation` (auto-subscribed on MCP SSE)
  │
  ▼
5. Atomic SQLite Commit + Transactional Outbox
     • Single SQLite transaction:
         a. Writes record (with `If-Match` / revision check if applicable)
         b. Appends `changes` row
         c. Inserts matching `after_*` rows into `invocations` (status = `pending`)
     • Wakes in-memory worker/SSE watch bus after commit
  │
  ▼
6. Asynchronous `after_*` Delivery
     • Pull Workers lease & complete invocations, or Direct HTTP dispatcher POSTs
     • Retries with exponential backoff + jitter; terminal failures enter `dead_letter`
```

### Proposals + `before_*` Timing

- **`before_*` runs before creating the proposal.** This ensures the human reviewer in the Console inbox sees the normalized/enriched payload (e.g., computed `total_cents`, resolved `invoice_number`, or sanitized text) rather than raw incomplete input.
- **Optimistic conflict protection on approval:** For `update` and `delete` proposals, the proposal records the record's `etag` at proposal-creation time (`base_etag`). When a human approves the proposal, Homestead enforces `If-Match: base_etag` inside the commit transaction, failing cleanly with `409 Conflict` if the record changed while awaiting approval.
- **Approval commit:** Approving a proposal writes the approved payload and atomically enqueues `after_*` outbox invocations. By default `before_*` hooks are **not** re-run on approval (preventing duplicate side effects or re-escalation), unless a hook explicitly sets `recheck_on_approval: true`.

---

## 3. Resource & SQLite Data Model

All entities follow AEP-122 paths (`workers/{id}`, `hooks/{id}`, `actions/{id}`, `invocations/{id}`) with lowercase letter-prefixed IDs and RFC 3339 `_time` timestamps.

### 3.1 `workers`

Represents a registered external worker identity (used by Pull Workers to authenticate and maintain live presence).

```sql
CREATE TABLE IF NOT EXISTS workers (
    id                 TEXT PRIMARY KEY,          -- lowercase slug, e.g. "billing-service"
    display_name       TEXT NOT NULL DEFAULT '',
    description        TEXT NOT NULL DEFAULT '',
    disabled           INTEGER NOT NULL DEFAULT 0,
    last_heartbeat_time TEXT,
    metadata_json      TEXT NOT NULL DEFAULT '{}', -- SDK version, language, host info
    create_time        TEXT NOT NULL,
    update_time        TEXT NOT NULL
);
```

- Worker authentication uses opaque revocable tokens in the existing `tokens` table with `kind = 'worker'`, prefix `hbw_`, and `principal = 'workers/{id}'`.
- A worker is considered **online** if it has an active `:poll` connection or `last_heartbeat_time` within the liveness window (default `30s`).

### 3.2 `hooks`

Durable lifecycle bindings attached to a collection and CRUD event.

```sql
CREATE TABLE IF NOT EXISTS hooks (
    id                   TEXT PRIMARY KEY,        -- e.g. "invoice-totals"
    display_name         TEXT NOT NULL DEFAULT '',
    description          TEXT NOT NULL DEFAULT '',
    collection           TEXT NOT NULL,           -- target collection name (or "*" for audit hooks on after_*)
    event                TEXT NOT NULL,           -- "before_create" | "before_update" | "before_delete"
                                                  -- | "after_create" | "after_update" | "after_delete"
    priority             INTEGER NOT NULL DEFAULT 100, -- ascending execution order for before_*
    enabled              INTEGER NOT NULL DEFAULT 1,
    filter_cel           TEXT,                    -- optional CEL predicate (e.g. "actor.is_agent == true")

    -- Target transport
    transport            TEXT NOT NULL,           -- "pull" | "http"
    worker_id            TEXT,                    -- required when transport = "pull"
    http_url             TEXT,                    -- required when transport = "http"
    http_secret_hash     TEXT,                    -- optional encrypted/stored HMAC signing secret reference
    http_headers_json    TEXT NOT NULL DEFAULT '{}',

    -- Reliability & timeout
    timeout_ms           INTEGER NOT NULL DEFAULT 5000,   -- sync default 5000ms (max 30000ms); async default 30000ms
    failure_policy       TEXT NOT NULL DEFAULT 'fail_closed', -- "fail_closed" | "fail_open" (before_* only)
    max_attempts         INTEGER NOT NULL DEFAULT 5,      -- async after_* retry cap (1..20)
    recheck_on_approval  INTEGER NOT NULL DEFAULT 0,      -- before_* only

    -- Security & loop control
    token_mode           TEXT NOT NULL DEFAULT 'none',    -- "none" | "scoped" | "delegated_actor"
    token_scopes_json    TEXT NOT NULL DEFAULT '[]',      -- e.g. ["audit_events:write", "invoices:read"]
    allow_self_trigger   INTEGER NOT NULL DEFAULT 0,

    -- Introspection metadata (surfaced to OpenAPI, /v1/types, MCP, policies:explain)
    mutates_fields_json  TEXT NOT NULL DEFAULT '[]',      -- declared fields this before_* hook may mutate
    can_require_proposal INTEGER NOT NULL DEFAULT 0,

    create_time          TEXT NOT NULL,
    update_time          TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS hooks_by_collection_event
    ON hooks (collection, event, enabled, priority, id);
CREATE INDEX IF NOT EXISTS hooks_by_worker
    ON hooks (worker_id);
```

**Notes:**
- `collection = "*"` is allowed for `after_*` hooks (e.g., global audit/analytics pipelines), but disallowed for `before_*` hooks (preventing accidental global write latency or lockouts on system collections like `users`).
- Private `http_signing_secrets` (stored in a dedicated private table `hook_secrets`, never returned in `GET /v1/hooks` responses or `changes`) hold raw HMAC keys for `http` transport signing.

### 3.3 `actions`

Durable typed Custom Actions exposed over REST, SDK, CLI, OpenAPI, and MCP.

```sql
CREATE TABLE IF NOT EXISTS actions (
    id                   TEXT PRIMARY KEY,        -- e.g. "invoices-void"
    name                 TEXT NOT NULL,           -- AEP custom method name, e.g. "void" (slug)
    scope                TEXT NOT NULL,           -- "collection" | "record" | "global"
    collection           TEXT,                    -- required for "collection" and "record" scopes
    display_name         TEXT NOT NULL DEFAULT '',
    description          TEXT NOT NULL DEFAULT '',
    enabled              INTEGER NOT NULL DEFAULT 1,
    execution_mode       TEXT NOT NULL DEFAULT 'sync', -- "sync" | "async" (async returns AEP-151 Operation)

    -- Typed schemas (JSON Schema Draft 2020-12)
    input_schema_json    TEXT NOT NULL DEFAULT '{"type":"object","properties":{}}',
    output_schema_json   TEXT NOT NULL DEFAULT '{"type":"object"}',

    -- Target transport
    transport            TEXT NOT NULL,           -- "pull" | "http"
    worker_id            TEXT,
    http_url             TEXT,
    http_headers_json    TEXT NOT NULL DEFAULT '{}',
    timeout_ms           INTEGER NOT NULL DEFAULT 15000,
    max_attempts         INTEGER NOT NULL DEFAULT 3,      -- async actions only

    -- Authorization (Permissions v2 CEL)
    allow_cel            TEXT NOT NULL DEFAULT 'false',   -- e.g. "actor.is_authenticated && record.owner == actor.id"
    require_proposal_cel TEXT,                            -- e.g. "actor.is_agent == true"
    expose_mcp           INTEGER NOT NULL DEFAULT 1,      -- publish in MCP tools/list when permitted

    -- Invocation credentials
    token_mode           TEXT NOT NULL DEFAULT 'delegated_actor', -- "none" | "scoped" | "delegated_actor"
    token_scopes_json    TEXT NOT NULL DEFAULT '[]',

    create_time          TEXT NOT NULL,
    update_time          TEXT NOT NULL,
    UNIQUE(scope, collection, name)
);
CREATE INDEX IF NOT EXISTS actions_by_collection ON actions (collection, enabled);
CREATE INDEX IF NOT EXISTS actions_by_worker ON actions (worker_id);
```

### 3.4 `invocations` (Transactional Outbox + Audit Log)

Unified execution log and durable work queue for both `after_*` hooks, async `actions`, and (optionally sampled/recorded) sync `before_*` / sync `actions` runs.

```sql
CREATE TABLE IF NOT EXISTS invocations (
    id                TEXT PRIMARY KEY,           -- prefix "inv", e.g. "inv8k2m..."
    kind              TEXT NOT NULL,              -- "before_create" | "before_update" | "before_delete"
                                                  -- | "after_create" | "after_update" | "after_delete"
                                                  -- | "action"
    mode              TEXT NOT NULL,              -- "sync" | "async"
    target_kind       TEXT NOT NULL,              -- "hook" | "action"
    target_id         TEXT NOT NULL,              -- hooks/{id} or actions/{id}
    transport         TEXT NOT NULL,              -- "pull" | "http"
    worker_id         TEXT,                       -- routing key for pull workers
    operation_id      TEXT,                       -- linked operations/{id} for async actions

    status            TEXT NOT NULL,              -- "pending" | "leased" | "succeeded" | "failed" | "dead_letter" | "timed_out"
    attempt           INTEGER NOT NULL DEFAULT 0,
    max_attempts      INTEGER NOT NULL DEFAULT 1,
    next_attempt_time TEXT NOT NULL,              -- backoff schedule for async retries
    lease_token       TEXT,                       -- random lease fencing token
    lease_expire_time TEXT,

    collection        TEXT,
    record_id         TEXT,
    actor_path        TEXT NOT NULL,
    trigger_depth     INTEGER NOT NULL DEFAULT 0,
    origin_hook       TEXT,

    payload_json      TEXT NOT NULL,              -- JSON envelope sent to worker (excluding ephemeral token)
    result_json       TEXT,                       -- worker decision/output
    error_json        TEXT,                       -- RFC 9457 error on failure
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
CREATE INDEX IF NOT EXISTS invocations_by_target
    ON invocations (target_kind, target_id, create_time DESC);
```

---

## 4. Wire Protocol (Language-Agnostic Contract)

Both **Pull Workers** and **Direct HTTP** endpoints receive the exact same JSON envelope and return the exact same JSON response.

### 4.1 Invocation Request Envelope

#### For Lifecycle Hooks (`before_*` / `after_*`)

```json
{
  "invocation_id": "inv_01j...",
  "lease_token": "lease_9f3...",
  "kind": "before_create",
  "hook": "hooks/invoice-totals",
  "attempt": 1,
  "deadline_time": "2026-12-19T23:55:05Z",
  "collection": "invoices",
  "record_id": null,
  "actor": {
    "principal": "users/u8f3k",
    "client": "apps/billing-agent",
    "is_agent": true,
    "is_superuser": false,
    "groups": ["groups/finance-agents"]
  },
  "before": null,
  "next": {
    "owner": "users/u8f3k",
    "items": [{ "qty": 2, "unit_cents": 2100 }]
  },
  "changed_fields": ["owner", "items"],
  "trigger_depth": 0,
  "origin_hook": null,
  "api_base_url": "http://127.0.0.1:8080",
  "token": "hbi_..."
}
```

- On `after_create` / `after_update` / `after_delete`, `record` contains the committed snapshot (with `id`, `path`, `etag`, `create_time`, `update_time`), `before` contains the pre-change snapshot (for `update`/`delete`), and `changed_fields` lists top-level changed keys.
- `token` is omitted (`null`) when `token_mode == "none"`.

#### For Custom Actions (`action`)

```json
{
  "invocation_id": "inv_01j...",
  "lease_token": "lease_9f3...",
  "kind": "action",
  "action": "actions/invoices-void",
  "action_name": "void",
  "scope": "record",
  "attempt": 1,
  "deadline_time": "2026-12-19T23:55:15Z",
  "collection": "invoices",
  "record_id": "inv_42",
  "record": { "path": "invoices/inv_42", "id": "inv_42", "total_cents": 4200, "status": "open" },
  "input": { "reason": "duplicate charge" },
  "actor": {
    "principal": "users/u8f3k",
    "is_agent": false,
    "is_superuser": false,
    "groups": []
  },
  "trigger_depth": 0,
  "api_base_url": "http://127.0.0.1:8080",
  "token": "hbi_..."
}
```

### 4.2 Worker Response Payloads

#### `before_*` Hook Decisions

```json
// 1. Allow unchanged
{ "decision": "allow" }

// 2. Mutate (RFC 7396 JSON Merge Patch applied to `next`, then schema-revalidated)
{
  "decision": "mutate",
  "patch": { "total_cents": 4200, "invoice_number": "INV-2026-0042" }
}

// 3. Reject (aborts CRUD write with RFC 9457 Problem Details)
{
  "decision": "reject",
  "status": 422,
  "title": "Invalid invoice",
  "detail": "Invoice total must be greater than zero",
  "field_errors": { "items": "at least one positive line item is required" }
}

// 4. Dynamically escalate to AEP-151 Proposal & Review Inbox
{
  "decision": "require_proposal",
  "title": "Approve high-value agent invoice",
  "reason": "Agent-created invoice exceeds $500 autonomous limit",
  "patch": { "total_cents": 75000 }
}
```

*(Note: `require_proposal` may optionally include `patch` so the hook can both enrich the record and escalate it in one step.)*

#### `after_*` Hook Completion

```json
{ "status": "ok", "output": { "email_id": "msg_123" } }
```

#### Custom Action Completion

```json
{ "output": { "voided": true, "refund_id": "re_99" } }
```

### 4.3 Transport 1: Pull Workers

Pull Workers connect outbound using `Authorization: Bearer hbw_...`:

| Method & Path | Purpose |
| --- | --- |
| `POST /v1/workers/{id}:poll` | Long-polls (default `wait_ms: 25000`, `max_items: 1..16`) for pending sync or async invocations targeting `workers/{id}`. Woken instantaneously by an in-memory `tokio::sync::Notify` / `watch` signal—zero polling latency. Also updates `last_heartbeat_time`. Returns `200` with `{ "invocations": [...] }`. |
| `POST /v1/invocations/{id}:heartbeat` | Extends `lease_expire_time` for long-running async jobs (requires matching `lease_token`). |
| `POST /v1/invocations/{id}:complete` | Submits the worker decision/output (requires matching `lease_token`). For sync calls, resolves the waiting in-memory `oneshot` channel immediately; for async actions, completes the linked AEP-151 `Operation`. |
| `POST /v1/invocations/{id}:fail` | Reports an execution error (`retryable: true | false`, `detail`, optional `status`). Retryable async jobs reschedule with exponential backoff + jitter (`min(2^attempt * 1s, 5m)`). |

**Sync Dispatch Fast Path (Pull Workers):**
1. When a `before_*` hook or sync `action` fires for `transport = "pull"`, Homestead checks whether `workers/{id}` has an active poller or recent heartbeat.
2. If no worker is online and `failure_policy == "fail_closed"`, Homestead fails fast (`503 Service Unavailable`, RFC 9457 Problem Details naming the unavailable hook/worker) without waiting the full `timeout_ms`. If `failure_policy == "fail_open"`, it logs a warning invocation and treats the hook as `allow`.
3. Otherwise, Homestead registers an in-memory `oneshot::Sender` keyed by `invocation_id`, notifies the worker's poll channel, and awaits the `oneshot` bounded by `timeout_ms`.

### 4.4 Transport 2: Direct HTTP

For `transport = "http"`, Homestead sends `POST <http_url>` with:
- `Content-Type: application/json`
- `X-Homestead-Invocation-Id: inv_01j...`
- `X-Homestead-Delivery-Attempt: 1`
- `X-Homestead-Timestamp: 1797753305`
- `X-Homestead-Signature: t=1797753305,v1=<hex hmac-sha256(secret, "{timestamp}.{raw_body}")>`

**HTTP response mapping:**
- `2xx` with JSON body → parsed as decision (`before_*`), output (`action`), or acknowledgement (`after_*`).
- `4xx` (except `408`/`429`) → non-retryable failure (for `before_*` with `fail_closed`, surfaces as `502 Bad Gateway` unless body is valid `{ "decision": "reject", ... }`; for `after_*`, moves directly to `dead_letter`).
- `408`, `429`, `5xx`, connection error, or timeout → retryable for async `after_*`/actions; applies `failure_policy` (`fail_closed` → `503`/`504`, `fail_open` → `allow`) for sync `before_*`.
- **SSRF protection:** Direct HTTP URLs must be `https://` by default; `http://127.0.0.1` / `localhost` allowed only when explicitly permitted by server config (`HOMESTEAD_ALLOW_LOCAL_HOOK_URLS=1` or dev mode). Link-local metadata IPs (`169.254.169.254`, etc.) are blocked by default.

### 4.5 Delivery Semantics, Lease Sizing & Worker Deduplication

Async hooks (`after_*`) and async Custom Actions use **at-least-once delivery**:

- **Lease alignment with `timeout_ms`:** When leasing an async HTTP invocation, Homestead automatically sizes `lease_expire_time` to at least `ceil(timeout_ms / 1000) + 30s` (up to 360 s) so a slow HTTP target never has its lease reclaimed while the socket is still in flight. Pull Workers can extend long jobs via `POST /v1/invocations/{id}:heartbeat`.
- **When retries happen:** If the server crashes mid-delivery, a worker lease expires without `:complete`/`:fail`, or a worker/HTTP target returns a retryable error (`408`, `429`, `5xx`, network error, or `{ "retryable": true }`), Homestead increments `attempt` and redelivers the **same** invocation ID with exponential backoff until `max_attempts` is reached (then marks it `dead_letter`).
- **How workers deduplicate side effects:** Every delivery of the same logical event carries the **same immutable invocation ID**:
  - **Direct HTTP:** read the `X-Homestead-Invocation-Id` header (and `X-Homestead-Delivery-Attempt` for attempt count).
  - **Pull Workers:** read `invocation.id` (and `invocation.attempt`).
  - Record processed invocation IDs in a durable table or pass `invocation.id` as the upstream provider's idempotency key (e.g., Stripe `Idempotency-Key`, email message ID) so retries never duplicate external side effects.

---

## 5. Security, Least Privilege & Loop Prevention

### 5.1 Anti-Escalation (Aligned with Auth v2)
- All management endpoints (`/v1/workers*`, `/v1/hooks*`, `/v1/actions*`, `/v1/invocations*` admin replay/cancel) require `actor.is_superuser == true` **and** unconditionally return `403 Forbidden` whenever `actor.is_agent == true`.
- A prompt-injected agent can **never** register a hook, alter a hook's `http_url`, mint a worker token, or weaken `failure_policy`.

### 5.2 Scoped Invocation Tokens (`kind = "hook_invocation"`, prefix `hbi_`)
- Minted per invocation with `expire_time = deadline_time + 30s` (and revoked immediately on `:complete`/`:fail` for sync invocations).
- Three explicit modes configured on each hook/action:
  - `none`: No token minted (safest default for pure `before_*` validators/mutators).
  - `scoped`: Mints an app-style scoped token limited strictly to `token_scopes` (e.g., `["audit_events:write"]`). `is_superuser` is always `false`.
  - `delegated_actor`: Attenuates the calling actor's identity intersected with `token_scopes`—preserving row-level ownership, groups, and `is_agent` flags so a hook acting on behalf of an agent cannot escalate past what that agent/user could do.

### 5.3 Recursion & Infinite Loop Protection
- Every `hbi_` token stores `origin_hook` (e.g. `hooks/invoice-totals`) and `trigger_depth` (caller's `trigger_depth + 1`) on the token record (and in `ActorContext`).
- **Self-trigger suppression:** When evaluating hooks for a write initiated by a token with `origin_hook == H`, hook `H` is automatically skipped unless `H.allow_self_trigger == true`.
- **Global depth cap:** Default `max_trigger_depth = 5` (configurable up to `16`).
  - If a write exceeds `max_trigger_depth` while firing `before_*` hooks, Homestead aborts with `422 Unprocessable Entity` (`detail: "hook trigger depth limit (5) exceeded"`).
  - Async `after_*` chains exceeding `max_trigger_depth` are not enqueued and are logged in `invocations` with `status = "failed"` and a clear recursion diagnostic.

---

## 6. Custom Actions Across REST, OpenAPI, SDK, CLI & MCP

### 6.1 AEP HTTP Routes

| Scope | Endpoint | Behavior |
| --- | --- | --- |
| Collection action | `POST /v1/{collection}:{action_name}` | Evaluates `allow_cel` / `require_proposal_cel`, validates body against `input_schema`, invokes worker (`200 OK` for `sync`, `202 Accepted` + AEP-151 `Operation` for `async` or proposal). |
| Record action | `POST /v1/{collection}/{id}:{action_name}` | Loads record (enforcing `Read` visibility first so invisible records return `404`), evaluates CEL with `{ actor, record, input }`, validates `input_schema`, invokes worker. |
| Global action | `POST /v1/actions/{id}:invoke` | Same flow without a parent collection/record. |

### 6.2 Permissions v2 & Proposals Integration
- Action CEL expressions (`allow_cel`, `require_proposal_cel`) use the exact same compiled CEL engine as collection policies, with bindings:
  - `actor` (`id`, `principal`, `is_agent`, `is_superuser`, `groups`, `client`)
  - `input` (validated action request body)
  - `record` (for `record`-scoped actions)
- If `require_proposal_cel` evaluates to `true`, Homestead creates a `Proposal` with a new `ProposalChange::ActionInvoke { action_id, collection, record_id, input }` variant and returns `202 Accepted` + `operations/{id}`. When a human approves the proposal, Homestead dispatches the action to its worker and completes the operation with the action's output!

### 6.3 Automatic MCP, OpenAPI, SDK & CLI Exposure
- **MCP (`crates/server/src/mcp.rs`):**
  - Enabled actions with `expose_mcp == true` are dynamically added to `tools/list` as `action_<collection>_<name>` (or `action_<id>` for global actions), using the action's `description` and `input_schema` directly as the MCP tool's `inputSchema`.
  - Creating/updating/deleting an action emits `notifications/tools/list_changed` to connected MCP SSE sessions.
  - Calling the MCP tool invokes the exact same action handler (including Permissions v2, `require_proposal` → auto-subscribed AEP-151 `Operation`, and async `Operation` completion notifications).
- **OpenAPI 3.1 (`/v1/openapi.json`):**
  - Dynamically includes `POST /v1/{collection}:{action_name}` and `POST /v1/{collection}/{id}:{action_name}` paths with their real `input_schema` and `output_schema`.
  - Collection schemas include an `x-homestead-hooks` extension listing attached `before_*` / `after_*` hooks (`id`, `event`, `mutates_fields`, `can_require_proposal`, `failure_policy`).
- **Introspection (`/v1/types/{collection}` & `/v1/policies:explain`):**
  - `GET /v1/types/{collection}` returns `hooks` and `actions` metadata for that collection.
  - `POST /v1/policies:explain` includes `matched_hooks` (which `before_*` hooks will run for the simulated write and whether any declare `can_require_proposal`).
- **JS/TS SDK (`sdk/js/homestead.js`):**
  - Client invocation: `await client.collection("invoices").action("void", "inv_42", { reason })` (automatically supports `waitForOperation` on `202 Accepted`).
  - Worker runtime helper: `client.worker("billing-service", { token })` with `.beforeCreate(col, fn)`, `.beforeUpdate(col, fn)`, `.beforeDelete(col, fn)`, `.afterCreate(col, fn)`, `.afterUpdate(col, fn)`, `.afterDelete(col, fn)`, `.action(name, fn)`, `.start()` (concurrency, heartbeats, graceful `SIGINT` shutdown, and per-invocation `hb` client).
- **CLI (`homestead`):**
  - `homestead worker create|list|rotate-token|delete`
  - `homestead hook create|list|enable|disable|delete`
  - `homestead action create|list|invoke|delete`
  - `homestead invocation list|get|replay`

---

## 7. Management API Summary

All management endpoints require `superusers` auth (`is_agent == false`):

| Method & Path | Description |
| --- | --- |
| `POST /v1/workers` / `GET /v1/workers` / `GET /v1/workers/{id}` / `PATCH /v1/workers/{id}` / `DELETE /v1/workers/{id}` | Manage worker identities and inspect online status (`online: bool`, `last_heartbeat_time`). Creating a worker returns its one-time `hbw_` token. |
| `POST /v1/workers/{id}:rotateToken` | Revoke old worker token(s) and issue a new one-time `hbw_` token. |
| `POST /v1/hooks` / `GET /v1/hooks` / `GET /v1/hooks/{id}` / `PATCH /v1/hooks/{id}` / `DELETE /v1/hooks/{id}` | CRUD for lifecycle hooks (`before_*` / `after_*`). |
| `POST /v1/actions` / `GET /v1/actions` / `GET /v1/actions/{id}` / `PATCH /v1/actions/{id}` / `DELETE /v1/actions/{id}` | CRUD for Custom Actions. |
| `GET /v1/invocations` / `GET /v1/invocations/{id}` | Inspect execution history, latency, payloads, decisions, and dead-letter errors (filterable by `target_id`, `status`, `collection`, `worker_id`). |
| `POST /v1/invocations/{id}:replay` | Re-enqueue a `failed` or `dead_letter` async invocation for immediate retry. |

---

## 8. Phased Implementation Plan

To keep each PR focused, reviewable, and thoroughly tested:

1. **PR 1 — Core Storage, Outbox & Worker Auth (`crates/core`):**
   - SQLite tables (`workers`, `hooks`, `hook_secrets`, `actions`, `invocations`), CRUD methods, worker token issuance (`hbw_`), scoped/delegated invocation token issuance (`hbi_`) with `origin_hook` + `trigger_depth`, transactional outbox enqueue helper (`enqueue_after_hooks_on_tx`), lease/retry/dead-letter state machine, and unit tests.
2. **PR 2 — Runtime Dispatcher & CRUD Lifecycle Integration (`crates/server`):**
   - Pull Worker protocol (`:poll`, `:heartbeat`, `:complete`, `:fail`) backed by in-memory `Notify` + `oneshot` sync waiter registry.
   - Direct HTTP dispatcher with HMAC-SHA256 signing, SSRF guard, and async background worker loop (lease reaper + exponential backoff).
   - Full `before_*` (`allow` / `mutate` / `reject` / `require_proposal`) + atomic `after_*` outbox integration in `ops::create_or_propose`, `ops::update_or_propose`, `ops::delete_or_propose`, and proposal approval (`base_etag` conflict check).
   - Management endpoints (`/v1/workers`, `/v1/hooks`, `/v1/invocations`, `:replay`), `/v1/types/{collection}` & `/v1/policies:explain` enrichment, and end-to-end integration tests in `crates/homestead/tests/homestead.rs` (testing both Pull Worker and live mock HTTP server, mutate, reject, dynamic `require_proposal`, transactional outbox retries, and loop suppression).
3. **PR 3 — Custom Actions, OpenAPI & MCP Tool Exposure (`crates/core`, `crates/server`):**
   - `/v1/actions` CRUD, `POST /v1/{collection}:{action}`, `POST /v1/{collection}/{id}:{action}`, `POST /v1/actions/{id}:invoke`.
   - Sync + async AEP-151 `Operation` execution, Permissions v2 CEL authorization, `ProposalChange::ActionInvoke`, dynamic OpenAPI 3.1 generation, and live MCP `tools/list` + `notifications/tools/list_changed` + `tools/call` routing.
4. **PR 4 — JS/TS SDK Worker Runtime, CLI & Console UI (`sdk/js`, `crates/homestead`, `web`):**
   - `client.worker(...)` ergonomic pull-worker runner + `client.collection(c).action(...)` + `client.workers`/`hooks`/`actions`/`invocations` admin helpers + unit tests.
   - `homestead` CLI subcommands (`worker`, `hook`, `action`, `invocation`).
   - Console UI view (`#/automation` or `#/hooks`) showing Workers (live online status), Hooks, Actions, and Invocation / Dead-Letter log with one-click Replay.

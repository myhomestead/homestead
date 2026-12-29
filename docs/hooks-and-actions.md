# Hooks, Custom Actions & Proactive Schedules

Homestead lets you attach custom business logic, background workflows, and AI automation to your collections **without an embedded JS VM** and without sacrificing security or durability.

Everything shares one unified automation runtime—configurable via `homestead.yaml`, the Console **Hooks & Actions** (`#/automation`) view, CLI, or REST API:

- **Lifecycle Hooks (`hooks/{id}`):** Run synchronously before writes (`before_create`, `before_update`, `before_delete`) to validate, enrich, reject, or escalate to a Proposal—or asynchronously after commits (`after_create`, `after_update`, `after_delete`) and proposal events (`after_proposal_create`, `after_proposal_decide`) via a durable transactional outbox.
- **Custom Actions (`actions/{id}`):** Register typed domain verbs (`POST /v1/invoices/{id}:void`, `POST /v1/orders:reconcile`) with JSON Schema inputs/outputs and CEL permissions—automatically surfaced in OpenAPI 3.1, `@myhomestead/sdk`, CLI, and MCP (`action_*` tools).
- **Proactive Schedules (`schedules/{id}`):** Run cron-scheduled automations (daily digests, stale-ticket triage, periodic reconciliations) against an Action, Pull Worker, HTTP endpoint, or built-in AI prompt.

---

## 1. Three Execution Transports (Including Zero-Worker AI)

Choose the transport that fits each hook, action, or schedule:

| Transport | When to Use It | Infrastructure Needed |
| --- | --- | --- |
| **Built-in AI (`ai`)** | Auto-categorizing records, summarizing reports, triaging incoming data, or proposing AI-drafted updates with zero worker code. | **None** — runs directly through Homestead's brokered AI service (`Ollama` / `LM Studio` / cloud). |
| **Pull Worker (`pull`)** | Custom code in TypeScript, Python, Go, Rust, or any language running on your laptop, VPS, or private network. | Outbound long-poll connection (`hbw_` token) — **zero public ports or tunnels required**. |
| **Direct HTTP (`http`)** | Serverless / edge webhooks (Cloudflare Workers, AWS Lambda, internal services) with HMAC-SHA256 signatures. | HTTPS endpoint reachable from Homestead. |

*(Embedding Homestead in Rust? You can also attach zero-network in-process hooks and actions via [`Homestead::builder`](library-api.md).)*

---

## 2. Lifecycle Hooks (`before_*`, `after_*` & Proposal Hooks)

### Supported Events

| Event | Timing | Typical Use |
| --- | --- | --- |
| `before_create`, `before_update`, `before_delete` | Synchronous (outside SQLite write lock) | Validate invariants, compute fields (`mutate`), reject bad input (`reject`), or dynamically escalate to human review (`require_proposal`). |
| `after_create`, `after_update`, `after_delete` | Asynchronous (transactional outbox) | Trigger payouts, send emails/Slack messages, sync external APIs, or run AI enrichment. Supports `collection: "*"` for global audit hooks. |
| `after_proposal_create`, `after_proposal_decide` | Asynchronous (transactional outbox) | Notify external systems when an agent proposes a change or when a human approves/rejects/revises it. |

### Zero-Worker AI Hook Example

Auto-categorize incoming expenses on creation using a structured JSON Schema—no worker process required:

```sh
homestead hook create \
  --id auto-categorize-expense \
  --collection expenses \
  --event before_create \
  --ai-prompt 'Pick the best category for merchant "{{next.merchant}}" ($ {{next.amount}}).' \
  --ai-tier fast \
  --ai-mode mutate \
  --ai-schema '{"type":"object","required":["category"],"properties":{"category":{"type":"string","enum":["meals","travel","software","hardware","other"]}}}'
```

**AI handler modes (`--ai-mode` / `ai.mode`):**
- `output` — store/return the generated text or JSON (default for actions and `after_*` hooks).
- `mutate` — apply the model's structured JSON output as a merge patch to `next` (for `before_*` hooks).
- `propose` — automatically create a human-reviewed **Proposal** in `target_collection` (ideal for proactive AI hooks and schedules that draft work for humans to approve).
- `record_create` — insert a new record into `target_collection` directly.

Prompt templates support `{{path.to.field}}` interpolation against the invocation payload (e.g. `{{next.merchant}}`, `{{record.title}}`, `{{input.topic}}`), and `blob_fields` lets vision models inspect attached `blobs/{id}` PDFs and images by reference.

### Pull Worker Hook Example (`@myhomestead/sdk`)

```sh
# 1. Create a worker identity and save its one-time hbw_ token
homestead worker create payout-worker --name "Payout Worker"

# 2. Attach an after_update hook with a CEL filter
homestead hook create \
  --id expense-payout \
  --collection expenses \
  --event after_update \
  --worker payout-worker \
  --filter-cel 'next.status == "approved" && next.payout_status != "paid"' \
  --token-mode scoped \
  --scopes "expenses:write,payouts:write"
```

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({ url: "http://localhost:8787" });
const worker = hs.worker("payout-worker", { token: process.env.HOMESTEAD_WORKER_TOKEN });

worker.afterUpdate("expenses", async (ctx) => {
  // Deduplicate retries using the immutable `ctx.invocation_id`
  await ctx.hs!.collection("payouts").create({
    invocation_id: ctx.invocation_id,
    expense: ctx.record.path,
    amount: ctx.record.amount,
    status: "paid",
  });
});

await worker.start();
```

### Proposals + `before_*` Timing (`recheck_on_approval`)

1. `before_*` hooks run **before** creating a Proposal so reviewers see the normalized/enriched payload in the Review Inbox.
2. When a human approves a Proposal, Homestead enforces `If-Match: base_etag` to prevent overwriting concurrent edits, commits the change, and atomically enqueues matching `after_*` hooks in the same SQLite transaction.
3. By default, `before_*` hooks do not re-run on approval. Set `recheck_on_approval: true` on a hook (for example, a spending-cap validator) to force it to re-verify right before commit.

---

## 3. Typed Custom Actions (`actions/{id}`)

Custom Actions expose explicit domain operations with JSON Schema validation and Permissions v2 CEL rules:

| Scope | HTTP Endpoint | MCP Tool Name |
| --- | --- | --- |
| `collection` | `POST /v1/{collection}:{name}` | `action_<collection>_<name>` |
| `record` | `POST /v1/{collection}/{id}:{name}` | `action_<collection>_<name>` |
| `global` | `POST /v1/actions/{id}:invoke` | `action_<id>` |

```sh
# Create a zero-worker AI action on the `expenses` collection
homestead action create \
  --id summarize-expenses \
  --name summarize \
  --scope collection \
  --collection expenses \
  --allow-cel 'actor.is_authenticated' \
  --ai-tier smart \
  --ai-prompt 'Summarize the latest expenses and call out anything unusual.'

# Invoke via CLI (or via REST, SDK, or MCP)
homestead action invoke expenses:summarize
```

- **Tri-state approvals:** Set `--require-proposal-cel 'actor.is_agent'` on any sensitive action (like `invoices/{id}:refund`). When an agent invokes it, Homestead returns `202 Accepted` + an AEP-151 Operation and only dispatches the worker once a human approves.
- **Sync vs. Async:** `execution_mode: "sync"` returns `200 OK` with `{ output }`; `execution_mode: "async"` returns `202 Accepted` + an AEP-151 Operation completed when the worker finishes.
- **Automatic discovery:** Actions with `expose_mcp: true` appear in MCP `tools/list` (filtered by caller permissions) and emit `notifications/tools/list_changed` when updated, and appear automatically in live OpenAPI 3.1 (`/v1/openapi.json`).

---

## 4. Proactive Cron Schedules (`schedules/{id}`)

Run recurring background tasks or proactive AI agents directly from Homestead—no external cron daemon or Celery beat required:

```sh
# Every Monday at 09:00 UTC, draft a weekly digest proposal via built-in AI
homestead schedule create \
  --id weekly-digest \
  --name "Weekly Expense Digest" \
  --cron "0 9 * * 1" \
  --ai-tier smart \
  --ai-mode propose \
  --ai-target-collection digests \
  --ai-prompt "Draft a concise weekly summary of team expenses for Monday standup."

# Manage or test-fire schedules anytime
homestead schedule list
homestead schedule trigger weekly-digest
homestead schedule disable weekly-digest
```

Schedules can target an existing **Custom Action** (`--action`), a **Pull Worker** (`--worker`), an **HTTP endpoint** (`--url`), or a **built-in AI prompt** (`--ai-prompt`), and can be declared directly in `homestead.yaml` under `schedules:`.

---

## 5. Wire Protocol, Retries & Security Reference

### CRUD Write Pipeline Order

1. **Auth, Guardrails & Permissions v2 (CEL)** + recursion depth check (`trigger_depth <= 5`).
2. **Schema Validation (Pass 1).**
3. **Synchronous `before_*` Hooks** (ordered by `priority ASC, id ASC`): each returns `{ "decision": "allow" }`, `{ "decision": "mutate", "patch": {...} }`, `{ "decision": "reject", "status": 422, "title": "...", "detail": "..." }`, or `{ "decision": "require_proposal", "title": "...", "reason": "...", "patch"?: {...} }`. Any `mutate` re-runs schema validation.
4. **Proposal Gate:** If policy, guardrail, or any `before_*` hook requested approval, stage a Proposal + AEP-151 Operation and return `202 Accepted`.
5. **Atomic SQLite Commit + Transactional Outbox:** Write the record, append `changes`, and insert matching `after_*` invocations in one SQLite transaction.
6. **Async Delivery:** Pull Workers, HTTP dispatcher, or AI runner execute outbox jobs with exponential backoff retries (`max_attempts`) and a dead-letter queue replayable via `homestead invocation replay <id>`.

### Invocation Payload & Deduplication

Pull Workers and Direct HTTP endpoints receive the exact same JSON envelope (`invocation_id`, `lease_token`, `kind`, `attempt`, `deadline_time`, `collection`, `record_id`, `parent`, `path`, `actor`, `before`, `next`/`record`, `changed_fields`, `api_base_url: "http://127.0.0.1:8787"`, and optional scoped `token`).

- **At-least-once delivery:** Async retries always carry the **same immutable `invocation_id`** (`X-Homestead-Invocation-Id` header for HTTP; `ctx.invocation_id` for Pull Workers). Use it as your idempotency key so retries never duplicate external charges or emails.
- **HTTP signing & SSRF protection:** Direct HTTP calls include `X-Homestead-Timestamp` and `X-Homestead-Signature: t=<ts>,v1=<hex hmac-sha256(secret, "{ts}.{raw_body}")>`. URLs must be `https://` by default (set `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS=1` for local dev); link-local metadata IPs are blocked.
- **Fast-fail Pull Workers:** If no Pull Worker is online for a `fail_closed` sync hook, Homestead fails fast with `503 Service Unavailable` rather than blocking until `timeout_ms`.

### Least Privilege & Loop Prevention

- **Superuser-only management:** Agents (`actor.is_agent == true`) are unconditionally blocked (`403`) from managing workers, hooks, actions, schedules, or invocations.
- **Scoped invocation tokens (`hbi_`):** Choose `token_mode: "none"` (default for pure validators), `"scoped"` (limited strictly to `token_scopes`, never superuser), or `"delegated_actor"` (attenuated intersection of the calling actor and `token_scopes`).
- **Recursion guard:** Every `hbi_` token tracks `origin_hook` and `trigger_depth`. Hooks skip self-triggering by default (`allow_self_trigger: false`), and chains exceeding `max_trigger_depth` (default `5`) abort cleanly.

### Management Endpoints

| Method & Path | Purpose |
| --- | --- |
| `GET/POST /v1/workers`, `GET/PATCH/DELETE /v1/workers/{id}`, `POST /v1/workers/{id}:rotateToken` | Manage Pull Worker identities and `hbw_` tokens |
| `POST /v1/workers/{id}:poll`, `POST /v1/invocations/{id}:{heartbeat,complete,fail}` | Pull Worker execution protocol |
| `GET/POST /v1/hooks`, `GET/PATCH/DELETE /v1/hooks/{id}` | Manage CRUD and proposal lifecycle hooks |
| `GET/POST /v1/actions`, `GET/PATCH/DELETE /v1/actions/{id}` | Manage typed Custom Actions |
| `GET/POST /v1/schedules`, `GET/PATCH/DELETE /v1/schedules/{id}`, `POST /v1/schedules/{id}:trigger` | Manage proactive cron schedules |
| `GET /v1/invocations`, `GET /v1/invocations/{id}`, `POST /v1/invocations/{id}:replay` | Inspect execution logs and replay dead-letter jobs |

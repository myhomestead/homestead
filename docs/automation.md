# Hooks, Actions & Schedules

Homestead lets you attach validation, enrichment, side effects, typed domain endpoints, and recurring cron jobs directly to your collections—**without an embedded JavaScript VM** and with durable transactional guarantees.

Everything shares one unified automation runtime configurable in `homestead.yaml`, the Console **Hooks & Actions** (`#/automation`) view, CLI, or REST API:

| Primitive | Path | What It Does |
| --- | --- | --- |
| **Lifecycle Hooks** | `hooks/{id}` | Runs synchronously before writes (`before_*`) or asynchronously after commits (`after_*`) and proposal events (`after_proposal_*`). |
| **Custom Actions** | `actions/{id}` | Exposes typed domain verbs (`POST /v1/invoices/{id}:void`) across REST, OpenAPI 3.1, SDK, CLI, and MCP (`action_*`). |
| **Proactive Schedules** | `schedules/{id}` | Runs cron-scheduled automations against an Action, Pull Worker, HTTP webhook, or built-in AI prompt. |

---

## 1. Choose an Execution Transport

Every hook, action, or schedule runs on one of three transports (plus in-process Rust traits if [embedding Homestead in Rust](rust-library.md)):

| Transport | Best For | Infrastructure Required |
| --- | --- | --- |
| **Built-in AI (`ai`)** | Categorizing records, extracting fields, summarizing reports, or drafting human-reviewed proposals with zero worker code. | **None** — uses Homestead's [Brokered AI](ai.md) (Ollama, LM Studio, or cloud). |
| **Pull Worker (`pull`)** | Custom code in TypeScript, Python, Go, or Rust on your laptop, VPS, or private network. | Outbound long-poll (`hbw_` token) — **no public port or tunnel**. See [Pull Workers & Webhooks](workers.md). |
| **Direct HTTP (`http`)** | Serverless/edge webhooks (Cloudflare Workers, Lambda, internal APIs) with HMAC-SHA256 signing. | HTTPS endpoint reachable from Homestead. See [Pull Workers & Webhooks](workers.md). |

---

## 2. Lifecycle Hooks (`before_*`, `after_*`, Proposal Hooks)

### Supported Events

| Event | Execution | What It Can Do |
| --- | --- | --- |
| `before_create`, `before_update`, `before_delete` | Synchronous (ordered by `priority ASC, id ASC`, outside the SQLite write lock) | Return `allow`, `mutate` (merge patch into `next` + re-validate schema), `reject` (RFC 9457 error), or `require_proposal` (escalate to Review Inbox). |
| `after_create`, `after_update`, `after_delete` | Asynchronous (atomic transactional outbox) | Trigger payouts, send emails/Slack alerts, sync external APIs, or run AI enrichment. Supports `collection: "*"` for global audit hooks. |
| `after_proposal_create`, `after_proposal_decide` | Asynchronous (atomic transactional outbox) | React whenever an agent opens a proposal or a human approves, rejects, or requests changes. |

### Zero-Worker AI Hook Example

Auto-categorize incoming expenses on creation using a structured JSON Schema—zero external worker code needed:

<!-- tabs:start -->
#### `homestead.yaml`
```yaml
hooks:
  auto-categorize:
    collection: expenses
    event: before_create
    ai:
      tier: fast
      mode: mutate
      prompt: 'Pick the best category for merchant "{{next.merchant}}" (${{next.amount}}).'
      output_schema:
        type: object
        required: [category]
        properties:
          category: { type: string, enum: [meals, travel, software, hardware, other] }
    mutates_fields: [category]
```

#### CLI
```sh
homestead hook create \
  --id auto-categorize \
  --collection expenses \
  --event before_create \
  --ai-prompt 'Pick the best category for merchant "{{next.merchant}}" (${{next.amount}}).' \
  --ai-tier fast \
  --ai-mode mutate \
  --ai-schema '{"type":"object","required":["category"],"properties":{"category":{"type":"string","enum":["meals","travel","software","hardware","other"]}}}'
```
<!-- tabs:end -->

### Built-In AI Handler Modes (`ai.mode`)

- **`output`** — Return or log the generated text/JSON (default for actions and `after_*` hooks).
- **`mutate`** — Apply the model's structured JSON output as a merge patch to `next` (for `before_*` hooks).
- **`propose`** — Automatically stage a human-reviewed **Proposal** in `target_collection` (ideal for proactive AI hooks and cron schedules that draft work for humans).
- **`record_create`** — Insert a new record into `target_collection` directly.

Prompt templates support `{{path.to.field}}` interpolation against the invocation payload (`{{next.merchant}}`, `{{record.title}}`, `{{input.topic}}`), and `blob_fields` lets `vision` models inspect attached `blobs/{id}` PDFs and images by reference.

### Proposals & `recheck_on_approval`

1. `before_*` hooks run **before** creating a Proposal so reviewers see the enriched/normalized fields in the Review Inbox.
2. When approved, Homestead checks `If-Match: base_etag`, commits the write, and atomically enqueues matching `after_*` hooks inside the **same SQLite transaction**.
3. By default, `before_*` hooks do not re-run on approval. Set `recheck_on_approval: true` on a validator hook (such as a live spending-cap check) to force Homestead to re-run it right before committing an approved proposal.

---

## 3. Typed Custom Actions (`actions/{id}`)

Custom Actions let you define domain verbs with JSON Schema validation and CEL rules—automatically exposed across REST, OpenAPI 3.1, `@myhomestead/sdk`, CLI, and MCP:

| Scope | HTTP Endpoint | MCP Tool Name |
| --- | --- | --- |
| `collection` | `POST /v1/{collection}:{name}` | `action_<collection>_<name>` |
| `record` | `POST /v1/{collection}/{id}:{name}` | `action_<collection>_<name>` |
| `global` | `POST /v1/actions/{id}:invoke` | `action_<id>` |

<!-- tabs:start -->
#### `homestead.yaml`
```yaml
actions:
  summarize-month:
    name: summarize_month
    scope: collection
    collection: expenses
    description: Summarize submitted expenses for the current month
    allow_cel: "actor.is_authenticated"
    require_proposal_cel: "false"
    expose_mcp: true
    ai:
      tier: smart
      prompt: "Summarize these monthly expenses and highlight any anomalies."
```

#### CLI
```sh
homestead action create \
  --id summarize-month \
  --name summarize_month \
  --scope collection \
  --collection expenses \
  --allow-cel 'actor.is_authenticated' \
  --ai-tier smart \
  --ai-prompt 'Summarize these monthly expenses and highlight any anomalies.'

homestead action invoke expenses:summarize_month
```

#### TypeScript SDK
```ts
const result = await hs.actions.invoke("expenses:summarize_month", {});
```
<!-- tabs:end -->

- **Tri-state approvals on actions:** Set `require_proposal_cel: "actor.is_agent"` on high-impact actions like `invoices/{id}:refund`. When an agent calls it, Homestead returns `202 Accepted` + an Operation and only runs the handler after a human approves.
- **Sync vs. Async:** `execution_mode: "sync"` returns `200 OK` with `{ output }`; `execution_mode: "async"` returns `202 Accepted` + an AEP-151 Operation that completes when the handler finishes.

---

## 4. Proactive Cron Schedules (`schedules/{id}`)

Run recurring jobs or proactive AI agents directly from Homestead—no external cron daemon or Celery beat required:

<!-- tabs:start -->
#### `homestead.yaml`
```yaml
schedules:
  weekly-digest:
    display_name: Weekly Expense Digest
    cron: "0 9 * * 1"
    timezone: UTC
    ai:
      tier: smart
      mode: propose
      target_collection: digests
      prompt: "Draft a concise weekly summary of team expenses for Monday standup."
```

#### CLI
```sh
homestead schedule create \
  --id weekly-digest \
  --name "Weekly Expense Digest" \
  --cron "0 9 * * 1" \
  --ai-tier smart \
  --ai-mode propose \
  --ai-target-collection digests \
  --ai-prompt "Draft a concise weekly summary of team expenses for Monday standup."

# Inspect, test-fire, or pause schedules anytime
homestead schedule list
homestead schedule trigger weekly-digest
homestead schedule disable weekly-digest
```
<!-- tabs:end -->

Schedules can invoke a **Custom Action** (`action:`), a **Pull Worker** (`worker:`), an **HTTP endpoint** (`http_url:`), or a **built-in AI prompt** (`ai:`).

---

## 5. Least Privilege & Recursion Protection

- **Superuser-only configuration:** Agents (`actor.is_agent == true`) are unconditionally blocked (`403`) from creating or editing hooks, actions, schedules, or workers.
- **Scoped invocation tokens (`hbi_`):** Choose `token_mode: "none"` (default for pure validators), `"scoped"` (strictly limited to `token_scopes`, never superuser), or `"delegated_actor"` (attenuated intersection of the triggering caller and `token_scopes`).
- **Loop prevention:** Every `hbi_` token tracks `origin_hook` and `trigger_depth`. Hooks skip self-triggering by default (`allow_self_trigger: false`), and chains deeper than `max_trigger_depth` (default `5`) abort cleanly.

---

## Next Steps

<!-- cards:start -->
- [Pull Workers & Webhooks](workers.md) — Run custom TypeScript, Python, Go, or Rust handlers with retries and HMAC verification.
- [Brokered AI & OpenAI Proxy](ai.md) — Configure Ollama, LM Studio, or cloud models for zero-worker AI hooks.
- [Embedding in Rust](rust-library.md) — Attach zero-network in-process hooks and actions via `Homestead::builder`.
<!-- cards:end -->

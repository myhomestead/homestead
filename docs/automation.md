# Hooks, actions, and schedules

Homestead runs validation, enrichment, side effects, typed domain endpoints, and cron jobs without an embedded JavaScript VM.

All three automation types share one runtime that you configure in `homestead.yaml`, **Hooks & Actions** (`#/automation`), the CLI, or REST:

| Type | Path | Purpose |
| --- | --- | --- |
| Lifecycle hooks | `hooks/{id}` | Run synchronously before writes (`before_*`) or asynchronously after commits (`after_*`) and proposal events (`after_proposal_*`). |
| Custom Actions | `actions/{id}` | Expose typed domain endpoints (`POST /v1/invoices/{id}:void`) across REST, OpenAPI 3.1, SDK, CLI, and MCP (`action_*`). |
| Proactive schedules | `schedules/{id}` | Run cron-scheduled jobs against a Custom Action, Pull Worker, HTTP webhook, or built-in AI prompt. |

---

## Choose an execution transport

Every hook, action, or schedule uses one of three transports. If you embed Homestead in Rust, you can also register in-process traits through [Embedding Homestead in Rust](rust-library.md).

| Transport | Best fit | Infrastructure required |
| --- | --- | --- |
| Built-in AI (`ai`) | Categorizing records, extracting fields, summarizing data, or drafting human-reviewed proposals without worker code. | None. Uses Homestead's [Brokered AI](ai.md) (Ollama, LM Studio, or cloud). |
| Pull Worker (`pull`) | Custom code in TypeScript, Python, Go, or Rust on a laptop, VPS, or private network. | Outbound long-poll with an `hbw_` token and no open ports. See [Pull Workers and webhooks](workers.md). |
| Direct HTTP (`http`) | Serverless webhooks (Cloudflare Workers, AWS Lambda, internal APIs) with HMAC-SHA256 signing. | HTTPS endpoint reachable from Homestead. See [Pull Workers and webhooks](workers.md). |

---

## Lifecycle hooks (`before_*`, `after_*`, and proposal hooks)

### Supported events

| Event | Timing | What it can do |
| --- | --- | --- |
| `before_create`, `before_update`, `before_delete` | Synchronous (ordered by `priority ASC, id ASC`, outside the SQLite write lock) | Return `allow`, `mutate` (merge patch into `next` and re-validate schema), `reject` (RFC 9457 error), or `require_proposal` (requires `can_require_proposal: true`). |
| `after_create`, `after_update`, `after_delete` | Asynchronous (atomic transactional outbox) | Trigger payouts, send email or Slack messages, sync external APIs, or run AI enrichment. Use `collection: "*"` for global audit hooks. |
| `after_proposal_create`, `after_proposal_decide` | Asynchronous (atomic transactional outbox) | Notify external systems when an agent opens a Proposal or when a human decides on it. |

### Zero-worker AI hook example

Auto-categorize incoming expenses on creation using structured JSON output with no worker process:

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

### Built-in AI handler modes (`ai.mode`)

- `output` returns or logs generated text or JSON (default for actions and `after_*` hooks).
- `mutate` merges structured JSON output into `next` on `before_*` hooks.
- `propose` stages a human-reviewed Proposal in `target_collection`.
- `record_create` inserts a new record directly into `target_collection`.

Prompt templates interpolate payload paths with `{{path.to.field}}` (for example `{{next.merchant}}`, `{{record.title}}`, or `{{input.topic}}`). Set `blob_fields` so `vision` models inspect attached `blobs/{id}` PDFs and images by reference.

### Proposals and `recheck_on_approval`

1. `before_*` hooks run before Homestead stages a Proposal, so reviewers see enriched fields in **Review Inbox**.
2. On approval, Homestead checks `If-Match: base_etag`, commits the write, and enqueues matching `after_*` jobs in the same SQLite transaction.
3. By default, `before_*` hooks do not run again on approval. Set `recheck_on_approval: true` on a validator hook (such as a spending-cap check) to re-run it right before commit.

---

## Typed Custom Actions (`actions/{id}`)

Custom Actions expose domain verbs with JSON Schema validation and CEL rules across REST, OpenAPI 3.1, `@myhomestead/sdk`, CLI, and MCP:

| Scope | HTTP endpoint | MCP tool name |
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

- **Tri-state approvals on actions.** Set `require_proposal_cel: "actor.is_agent"` on high-impact actions such as `invoices/{id}:refund`. When an agent calls it, Homestead returns `202 Accepted` with an Operation and runs the handler only after human approval.
- **Sync and async modes.** `execution_mode: "sync"` returns `200 OK` with `{ output }`. `execution_mode: "async"` returns `202 Accepted` with an AEP-151 Operation that completes when the handler finishes.

---

## Proactive cron schedules (`schedules/{id}`)

Run recurring jobs and proactive AI agents inside Homestead with no external cron daemon:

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

# Inspect, trigger now, or pause schedules
homestead schedule list
homestead schedule trigger weekly-digest
homestead schedule disable weekly-digest
```
<!-- tabs:end -->

Schedules can invoke a Custom Action (`action:`), a Pull Worker (`worker:`), an HTTP webhook (`http_url:`), or a built-in AI prompt (`ai:`).

---

## Least privilege and loop protection

- **Superuser-only configuration.** Agents (`actor.is_agent == true`) receive `403 Forbidden` if they try to manage hooks, actions, schedules, or workers.
- **Scoped invocation tokens (`hbi_`).** Set `token_mode` to `"none"` (default for pure validators), `"scoped"` (limited to `token_scopes`, never superuser), or `"delegated_actor"` (intersection of the triggering actor and `token_scopes`).
- **Recursion guard.** Every `hbi_` token tracks `origin_hook` and `trigger_depth`. Hooks skip self-triggering by default (`allow_self_trigger: false`), and chains deeper than `max_trigger_depth` (default `5`) abort.

---

## Next steps

<!-- cards:start -->
- [Pull Workers and webhooks](workers.md): Run custom TypeScript, Python, Go, or Rust handlers with retries and HMAC verification.
- [Brokered AI and OpenAI proxy](ai.md): Configure Ollama, LM Studio, or cloud models for zero-worker AI hooks.
- [Embedding Homestead in Rust](rust-library.md): Attach in-process Rust hooks and actions with `Homestead::builder`.
<!-- cards:end -->

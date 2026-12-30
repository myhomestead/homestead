# CLI and `homestead.yaml` reference

Command reference for the `homestead` binary and the declarative `homestead.yaml` (`api_version: homestead/v1`) Blueprint schema.

---

## CLI commands

### Server, dev, and Blueprints

```sh
# Production or standalone server
homestead serve [--dir <path>] [--db <path>] [--listen <addr>] [--origin <url>] \
  [--port <n>] [--public-dir <dir>] [--no-spa-fallback] [--cors-origins <origins>] \
  [--blob-backend local|s3|r2] [--blob-dir <dir>] [--blob-s3-bucket <bucket>] \
  [--blob-s3-endpoint <url>] [--blob-s3-region <region>] [--blob-s3-prefix <prefix>] [--open]

# Project-local dev loop (./.homestead/, watches homestead.yaml, live typegen)
homestead dev [--port <n>] [--dir <path>] [--public-dir <dir>] [--typegen <file>] [--open]

# Boot a local or GitHub Blueprint in one command
homestead up [<dir|file|github:owner/repo[@ref]>] [--port <n>] [--dir <path>] \
  [--mount app|root] [--adopt] [--force-conflicts] [--allow-breaking] \
  [--allow-security-changes] [--prune] [--force-delete-data] [--no-serve] [--yes] [--open]

# Declarative Blueprint management against a running server
homestead apply [-f <path|github:...>] [--dry-run] [--adopt] [--force-conflicts] \
  [--allow-breaking] [--allow-security-changes] [--prune] [--force-delete-data] \
  [--reset-seed] [--mount app|root] [--yes] [--json]
homestead export [-o <file>] [--blueprint-id <id>] [--include-seed] [--json]
homestead blueprint list [--json]
homestead blueprint info <id>
homestead blueprint detach <id> <resource>
homestead blueprint remove <id> [--prune] [--force-delete-data]
```

### Superusers, login, and MCP

```sh
homestead superuser create --email <email> --password <pw> [--name <name>] [--dir <path>] [--db <path>]
homestead superuser upsert --email <email> --password <pw> [--name <name>] [--dir <path>] [--db <path>]
homestead superuser list [--dir <path>] [--db <path>] [--json]
homestead superuser delete <email-or-id> [--dir <path>] [--db <path>]

homestead login --hub <url> (--token <token> | --email <email> --password <pw> [--user] \
  | --device [--scopes <s1,s2>] [--name <label>] [--ttl <secs>])
homestead status [--json]
homestead mcp
```

### Collections, queries, search, and codegen

```sh
homestead collections [--json]
homestead collection create <name> --fields <json> [--parent <parent>] [--type-name <singular>] [--prefix <xx>] [--description <text>]
homestead collection update <name> [--fields <json>] [--type-name <singular>] [--description <text>]
homestead collection delete <name> [--force]

homestead query <collection> [--parent <parent>] [--filter <cel>] [--order-by <field>] [--limit <n>] [--json]
homestead search <query> [--collection <name>] [--filter <cel>] [--mode auto|hybrid|fts|semantic] \
  [--fields <f1,f2>] [--recency-boost] [--limit <n>] [--json]
homestead search reindex [--collection <name>] [--force]

homestead typegen [--out <file>]
homestead openapi [--out <file>]
homestead context [--out <file>]
```

### Permissions, tokens, proposals, and guardrails

```sh
homestead explain --verb <read|create|update|extend|delete> --resource <path> [--actor <actor>] [--input <json>] [--json]

homestead token create <id> [--name <display_name>] [--kind app|agent] --scopes <s1,s2>
homestead token attenuate [--scopes <s1,s2>] [--ttl <secs>] [--cel <expr>] [--json]
homestead token undo <id> [--since <iso>]

homestead proposal list [--status <pending|needs_revision|approved|rejected|cancelled|expired>] [--limit <n>] [--json]
homestead proposal get <id> [--json]
homestead proposal approve <id> [--note <text>] [--force] [--json]
homestead proposal reject <id> [--reason <text>] [--json]
homestead proposal request-changes <id> --note <text> [--json]
homestead proposal undo <id> [--json]

homestead guardrails get [--json]
homestead guardrails set --mode <active|propose_only|read_only|paused> [--json]
homestead guardrails limits <app-id> [--max-writes-per-hour <n>] [--max-deletes-per-day <n>] \
  [--on-limit <deny|require_proposal>] [--json]
```

### Workers, hooks, actions, schedules, invocations, and backups

```sh
homestead worker create [<id>] [--name <display_name>] [--description <text>]
homestead worker list [--json]
homestead worker rotate-token <id>
homestead worker delete <id>

homestead hook create --collection <name> --event <ev> (--worker <id> | --url <url> | --ai-prompt <text>) \
  [--id <id>] [--priority <n>] [--secret <sec>] [--filter-cel <cel>] [--failure-policy fail_closed|fail_open] \
  [--token-mode none|scoped|delegated_actor] [--scopes <s1,s2>] \
  [--ai-tier fast|smart|vision] [--ai-mode output|mutate|propose|record_create] \
  [--ai-target-collection <col>] [--ai-schema <json>]
homestead hook list [--collection <name>] [--event <ev>] [--json]
homestead hook enable <id> | disable <id> | delete <id>

homestead action create --name <name> --scope collection|record|global [--collection <name>] \
  (--worker <id> | --url <url> | --ai-prompt <text>) [--id <id>] [--mode sync|async] \
  [--allow-cel <cel>] [--require-proposal-cel <cel>] [--input-schema <json>] [--description <text>] \
  [--ai-tier fast|smart|vision] [--ai-schema <json>]
homestead action list [--collection <name>] [--json]
homestead action invoke (<id> | <collection>:<name> | <collection>/<id>:<name>) [--input <json>]
homestead action delete <id>

homestead schedule create --cron <expr> (--action <id> | --worker <id> | --url <url> | --ai-prompt <text>) \
  [--id <id>] [--name <display_name>] [--description <text>] [--input <json>] [--secret <sec>] \
  [--ai-tier fast|smart|vision] [--ai-mode output|propose|record_create] [--ai-target-collection <col>] [--ai-schema <json>]
homestead schedule list [--json]
homestead schedule enable <id> | disable <id> | trigger <id> | delete <id>

homestead invocation list [--status <st>] [--worker <id>] [--collection <name>] [--limit <n>] [--json]
homestead invocation get <id>
homestead invocation replay <id>

homestead backup [now | list | verify [--recovery-key <key>]]
homestead --version
```

---

## Environment variables

| Variable | Used by | Description |
| --- | --- | --- |
| `HOMESTEAD_DIR` | `serve`, `superuser` | Overrides the default data root (`~/homestead`). |
| `HOMESTEAD_CONFIG_DIR` | CLI | Overrides the CLI login config directory. |
| `HOMESTEAD_SUPERUSER_EMAIL` | `serve` | Headless bootstrap: creates or updates the superuser on start when paired with a password. |
| `HOMESTEAD_SUPERUSER_PASSWORD` | `serve` | Password paired with `HOMESTEAD_SUPERUSER_EMAIL` (never logged). |
| `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS` | `serve` | Set to `1` in local development to allow `http://localhost` direct webhook URLs. |
| `HOMESTEAD_DISABLE_LOCAL_OCR` | `serve` | Disables local OCR preprocessing on uploaded blobs. |

---

## `homestead.yaml` schema

Manifests use `api_version: homestead/v1` and reject unknown fields (`deny_unknown_fields`). Only `blueprint.id` is required, and all resource maps are optional.

### Top-level structure

| Key | Type | Description |
| --- | --- | --- |
| `api_version` | `string` | `"homestead/v1"` (default). |
| `blueprint` | `object` | Required `id`, plus optional `name`, `version`, `description`, and `license`. |
| `site` | `object` | `{ dir, mount?: "app" \| "root", spa_fallback?: true }`. |
| `auth` | `object` | `{ signup_mode?: "open" \| "invite_only" \| "closed", password_min_length?: 8, require_email_verification?: false, allow_passkeys?: true }`. |
| `groups` | `map<id, Group>` | `{ display_name?, description?, members?: (string \| { member, role?: "member" \| "manager", expire_time? })[] }`. |
| `collections` | `map<name, Collection>` | `{ parent?, type_name?, prefix?, description?, fields: Field[], policy?: CollectionPolicy }`. Applied in topological order by both `parent` and `reference.collection` dependencies. |
| `agents` | `map<id, Agent>` | `{ display_name?, kind?: "agent" \| "app" (default "agent"), scopes: string[], groups?: string[] (bare IDs like "acme" or "groups/acme"), cel_constraint?, ai_policy?: { local_only?, daily_call_limit?, daily_token_limit? }, write_limits?: { max_writes_per_hour?, max_deletes_per_day?, on_limit?: "require_proposal" \| "deny" } }`. Retrieve or rotate tokens in Admin Console **API Tokens** (`#/tokens`). |
| `workers` | `map<id, Worker>` | `{ display_name?, description? }`. Mint or rotate `hbw_` tokens with `homestead worker rotate-token <id>`. |
| `hooks` | `map<id, Hook>` | `{ collection, event, display_name?, description?, priority?: 100, enabled?: true, filter_cel?, worker? \| http_url? \| ai?, http_secret?, http_headers?, timeout_ms?, failure_policy?: "fail_closed" \| "fail_open" (default "fail_closed"), max_attempts?: 5, recheck_on_approval?: false, token_mode?: "none" \| "scoped" \| "delegated_actor", token_scopes?, allow_self_trigger?: false, mutates_fields?: string[] (allowlist of fields a before_* hook may mutate), can_require_proposal?: false (set true to let a before_* hook return require_proposal) }`. Supported events: `before_create`, `before_update`, `before_delete`, `after_create`, `after_update`, `after_delete`, `after_proposal_create`, `after_proposal_decide` (collection `proposals` or `*`), and auth lifecycle events `auth_invite_created`, `auth_password_reset_requested`, `auth_email_verification_requested` (collection `auth`; `worker` or `http_url` only — `ai` is rejected). |
| `actions` | `map<id, Action>` | `{ name, scope: "collection" \| "record" \| "global", collection?, display_name?, description?, enabled?: true, execution_mode?: "sync" \| "async", input_schema?, output_schema?, worker? \| http_url? \| ai?, http_secret?, http_headers?, timeout_ms?, max_attempts?: 3, allow_cel?, require_proposal_cel?, expose_mcp?: true, token_mode?, token_scopes? }`. |
| `schedules` | `map<id, Schedule>` | `{ cron (or cron_expr), timezone?: "UTC", display_name?, description?, enabled?: true, action? \| worker? \| http_url? \| ai?, http_secret?, http_headers?, input?, timeout_ms?, max_attempts?: 3, token_mode?: "scoped", token_scopes? }`. |
| `mcp_prompts` | `map<name, Prompt>` | `{ description?, arguments?: [{ name, description?, required? }], template }`. |
| `seed` | `map<collection, Record[]>` | Idempotent seed records created only when their explicit `id` does not exist. |

### `Field` schema

```yaml
- name: amount
  kind: number          # string | enum | number | integer | bool | timestamp | money | reference | array | object
  required: true        # default: false
  description: "..."
  searchable: true      # optional (set false to exclude from FTS5 and semantic index)
  default: 0            # static default on create
  default_now: false    # string or timestamp only: stamps UTC RFC 3339 on create
  immutable: false      # once non-null, cannot be changed on PATCH
  # Kind-specific constraints:
  # string:    min_length, max_length, pattern
  # enum:      values: [...]
  # number or integer: minimum, maximum, exclusive_minimum, exclusive_maximum, multiple_of
  # reference: collection: "<name>"
  # array:     of: { kind: ... }, min_items, max_items, unique_items
  # object:    fields: [ ... ]
```

### `ai:` handler block (hooks, actions, and schedules)

```yaml
ai:
  tier: fast              # fast | smart | vision
  mode: mutate            # output | mutate | propose | record_create
  prompt: "Extract fields for {{next.title}}."
  system: "Optional system prompt"
  output_schema: { ... }  # JSON Schema for validated structured output
  target_collection: ...  # required for mode: propose or record_create
  blob_fields: [receipt]  # reference fields pointing to blobs/{id} for vision
  max_tokens: 800
```

# CEL, MCP, and REST API reference

Technical reference for Homestead's CEL expression language, all 36 built-in MCP tools, and the AEP REST API endpoints.

---

## CEL reference

### Policy context variables (`actor`, `record`, `input`, `next`, `proposal`)

| Variable | Fields and type | Available in |
| --- | --- | --- |
| `actor` | `kind` (`anonymous` \| `superuser` \| `user` \| `person` \| `app` \| `agent` \| `share`), `id`, `path`, `user`, `client`, `principal`, `role`, `groups`, `client_groups`, `scopes`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` | All policy rules and hook filters |
| `record` | Existing record fields plus envelope (`path`, `id`, `owner`, `created_by`, `create_time`, `update_time`, `etag`, `ext`) | `read`, `update`, `delete`, `approve`, `before_*`, `after_*` |
| `input` | Incoming request body or RFC 7396 merge patch | `create`, `update` |
| `next` | Candidate post-mutation record | `create`, `update`, `approve`, `before_*`, `after_*` |
| `changed_fields` | `list<string>` of top-level keys changed on `PATCH` | `update`, `approve`, `before_update`, `after_update` |
| `proposal` | `id`, `path`, `status`, `title`, `reason`, `policy_reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` | `approve.allow`, `approve.deny` |

### Built-in CEL functions and operators

- **Policy helpers.**
  - `is_owner(actor, record)` returns `true` when `record.owner == actor.principal` or `record.owner in actor.groups`.
  - `in_group(actor, "groups/finance")` returns `true` when `actor.groups` contains the group (accepts `"finance"` or `"groups/finance"`).
  - `has_grant(actor, record, "read")` returns `true` when an active, non-expired grant covers the actor on that record or collection.
- **Reference traversal.** Dotted access through `reference` fields up to depth 2 (`record.project.owner == actor.principal`). Missing or unreadable references fail closed as `null`.
- **Standard operators and methods.** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `in`, `has(x.y)`, `timestamp("2026-12-29T00:00:00Z")`, `.contains()`, `.startsWith()`, `.endsWith()`.

---

## MCP tools reference

Homestead's Streamable HTTP MCP server (`/mcp`) exposes 36 built-in tools filtered by the caller's scopes, plus dynamic `action_<collection>_<name>` and `action_<id>` tools for Custom Actions with `expose_mcp: true`.

### Discovery and schemas (5)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `describe_homestead` | Read | None | Overview of permitted collections, actions, and endpoints. |
| `list_schemas` | Read | None | List visible collection schemas, fields, and policies. |
| `create_schema` | Write | `name`, `fields`, `parent?`, `type_name?`, `id_prefix?`, `description?`, `policy?` | Register a new collection (may stage a Proposal). |
| `update_schema` | Write | `name`, `fields?`, `description?`, `policy?` | Update a collection schema or policy. |
| `delete_schema` | Write | `name`, `force?` | Delete a collection. |

### Records and search (9)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `search_records` | Read | `query`, `collection?`, `filter?`, `mode?`, `fields?`, `recency_boost?`, `limit?` | Hybrid FTS5 and semantic search, permission-filtered and redacted. |
| `list_records` | Read | `collection`, `parent?`, `filter?`, `search?`, `search_mode?`, `order_by?`, `fields?`, `expand?`, `max_page_size?`, `page_token?` | List and query records with cursor pagination and `?expand=`. |
| `get_record` | Read | `path` | Fetch a single record by canonical path and its cross-record links. |
| `batch_get` | Read | `paths` (max 100) | Fetch up to 100 records in one call. |
| `list_revisions` | Read | `path`, `limit?` | Inspect AEP-162 revision history. |
| `create_record` | Write | `collection`, `body`, `parent?`, `id?`, `dry_run?` | Create a record (`200` or pending Operation). |
| `update_record` | Write | `path`, `patch`, `if_match?`, `dry_run?` | RFC 7396 JSON Merge Patch update. |
| `delete_record` | Write | `path`, `if_match?`, `force?`, `dry_run?` | Soft-delete a record (defaults to `require_proposal` for agents). |
| `undelete_record` | Write | `path`, `if_match?` | Restore a soft-deleted record. |

### Links and blobs (7)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `list_links` | Read | `path`, `rel?`, `direction?` | List typed cross-collection edges touching `path`. |
| `create_link` | Write | `from_path`, `relation`, `to_path` | Create a typed link between two records. |
| `delete_link` | Write | `from_path`, `relation`, `to_path` | Remove a typed link. |
| `list_blobs` | Read | `max_page_size?` | List visible content-addressed blobs (`blobs:read`). |
| `read_blob` | Read | `blob`, `max_chars?` | Read blob contents (`blobs:read`). |
| `inspect_blob` | Read | `blob`, `force?` | Extract OCR, PDF, or plain text and metadata (`blobs:read`). |
| `upload_blob` | Write | `content_type`, `text?` \| `content_base64?`, `owner?` | Upload a content-addressed blob (`blobs:write`). |

### Proposals and Operations (5)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `propose_changes` | Write | `changes` (1 to 100), `title?`, `reason?`, `derived_from?` | Stage an atomic multi-op Proposal (supports `$ref:N`). |
| `revise_proposal` | Write | `proposal_id`, `changes`, `title?`, `reason?`, `note?` | Revise a `pending` or `needs_revision` proposal in place. |
| `list_operations` | Read | `done?`, `max_page_size?` | List caller's AEP-151 Operations. |
| `get_operation` | Read | `path` | Inspect Operation status, response, or error. |
| `cancel_operation` | Write | `path` | Cancel an in-progress Operation and withdraw its Proposal. |

### Permissions and tokens (6)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `list_groups` | Read | None | List subject groups. |
| `list_grants` | Read | `subject?`, `resource?`, `effect?` | List visible resource grants. |
| `create_grant` | Write | `subject`, `resource`, `verbs?`, `effect?`, `fields?`, `condition?`, `expire_time?` | Create a grant (`grants:manage`, anti-escalation enforced). |
| `revoke_grant` | Write | `path` | Revoke a grant by ID or path. |
| `explain_policy` | Read | `verb`, `resource`, `actor?`, `input?` | Dry-run permission and hook simulator. |
| `attenuate_token` | Write | `scopes?`, `ttl_seconds?`, `expire_time?`, `cel_constraint?` | Mint a strictly narrower short-lived child token. |

### Brokered AI and Blueprints (4)

| Tool | Mode | Key parameters | Purpose |
| --- | --- | --- | --- |
| `ai_generate` | Read | `prompt`, `system?`, `tier?`, `schema?`, `blobs?`, `max_tokens?` | Invoke brokered AI (`ai:use`, plus `ai:vision` and `blobs:read` for blobs). |
| `list_blueprints` | Read | None | List installed `homestead.yaml` Blueprints. |
| `plan_blueprint` | Read | `manifest`, `options?` | Dry-run a Blueprint diff, drift check, and security impact summary. |
| `propose_blueprint` | Write | `manifest`, `title?`, `reason?`, `options?` | Submit a Blueprint apply as a human-reviewed Proposal. |

---

## REST API endpoints

Every running Homestead instance serves a live OpenAPI 3.1 document at `GET /v1/openapi.json`.

### Core data and search

| Method and path | Purpose |
| --- | --- |
| `GET /v1/openapi.json`, `GET /v1/types:typescript`, `GET /llms.txt` | Live OpenAPI 3.1, TypeScript codegen, and server LLM context |
| `GET /v1/types`, `POST /v1/types`, `GET /v1/types/{name}`, `PATCH /v1/types/{name}`, `DELETE /v1/types/{name}` | Manage dynamic collection schemas and policies |
| `GET /v1/{collection}`, `POST /v1/{collection}`, `POST /v1/{collection}:batchGet` | List (`filter`, `order_by`, `max_page_size`, `page_token`, `expand`), create (`?id=`), and batch get |
| `GET /v1/{collection}/{id}`, `PATCH /v1/{collection}/{id}`, `DELETE /v1/{collection}/{id}` | Get (`?expand=`), RFC 7396 Merge Patch (`If-Match`), and soft delete (`?force=true`) |
| `POST /v1/{collection}/{id}:undelete`, `GET /v1/{collection}/{id}/revisions` | Restore a soft-deleted record and list revision history |
| `GET /v1/search`, `POST /v1/search:reindex` | Hybrid FTS5 and semantic search |
| `GET /v1/changes`, `GET /v1/changes:stream` | Ordered change feed and real-time SSE stream (`Last-Event-ID`) |
| `GET /v1/links`, `POST /v1/links`, `DELETE /v1/links` | Cross-record typed graph links |
| `GET /v1/blobs`, `POST /v1/blobs`, `GET /v1/blobs/{id}`, `DELETE /v1/blobs/{id}`, `:inspect`, `:reprocess` | Content-addressed files and media variants |

### Auth, access, proposals, and guardrails

| Method and path | Purpose |
| --- | --- |
| `POST /v1/superusers:bootstrap`, `:signInWithPassword`, `GET /v1/superusers`, `POST /v1/superusers`, `DELETE /v1/superusers` | Operator bootstrap and management |
| `GET /v1/auth/config`, `GET /v1/auth/settings`, `PATCH /v1/auth/settings`, `GET /v1/auth/me` | Auth configuration and active identity |
| `POST /v1/auth:{signUp,signInWithPassword,signOut,changePassword,requestPasswordReset,confirmPasswordReset}` | End-user authentication |
| `GET /v1/groups`, `POST /v1/groups`, `GET /v1/groups/{id}/members`, `POST /v1/groups/{id}/members`, `GET /v1/grants`, `POST /v1/grants` | Groups and per-resource grants |
| `POST /v1/tokens:attenuate`, `POST /v1/policies:explain` | Token attenuation and policy simulator |
| `GET /v1/proposals`, `POST /v1/proposals`, `POST /v1/proposals/{id}:{approve,reject,requestChanges,revise,undo}` | Human-in-the-loop proposals |
| `GET /v1/operations`, `GET /v1/operations/{id}`, `POST /v1/operations/{id}:cancel` | AEP-151 Long-Running Operations |
| `GET /v1/homestead/agent-guardrails`, `PATCH /v1/homestead/agent-guardrails`, `GET /v1/apps/{id}/guardrails`, `PATCH /v1/apps/{id}/guardrails`, `GET /v1/mcp/sessions` | Kill switch, per-agent velocity limits, and live MCP sessions |

### Automation, AI, Blueprints, and operations

| Method and path | Purpose |
| --- | --- |
| `GET /v1/workers`, `POST /v1/workers`, `POST /v1/workers/{id}:{poll,rotateToken}` | Pull Workers |
| `GET /v1/hooks`, `POST /v1/hooks`, `GET /v1/actions`, `POST /v1/actions`, `GET /v1/schedules`, `POST /v1/schedules`, `POST /v1/schedules/{id}:trigger` | Hooks, Custom Actions, and cron schedules |
| `GET /v1/invocations`, `POST /v1/invocations/{id}:{heartbeat,complete,fail,replay}` | Outbox execution and dead-letter replay |
| `GET /v1/ai/capabilities`, `POST /v1/ai:generate`, `GET /v1/ai/openai/v1/models`, `POST /v1/ai/openai/v1/chat/completions` | Brokered AI and OpenAI-compatible proxy |
| `GET /v1/blueprints`, `POST /v1/blueprints:{plan,apply}`, `GET /v1/blueprints:export` | Declarative Blueprint lifecycle |
| `POST /v1/homestead:{backup,verifyBackup,restore,restoreFromFolder}`, `GET /v1/backups`, `GET /v1/access-log`, `GET /v1/auth-events` | Encrypted backups, restore, and audit logs |

### AEP standards implemented

| Standard | Behavior in Homestead |
| --- | --- |
| **AEP-122** | Canonical resource paths (`expenses/ex8f3k2m`, `blobs/bl...`, `users/alex`) |
| **AEP-131 to AEP-136** | Standard CRUD and custom colon methods (`:batchGet`, `:undelete`, `:explain`, `:approve`, `:undo`, Custom Actions) |
| **AEP-151** | Long-Running Operations (`202 Accepted` on Proposals and async Custom Actions) |
| **AEP-154** | `ETag` and `If-Match` optimistic concurrency |
| **AEP-158 and AEP-160** | Cursor pagination (`max_page_size`, `page_token`) and CEL `filter` queries |
| **AEP-162 and AEP-164** | Append-only revisions (`/revisions`) and soft delete (`:undelete`) |
| **AEP-231 and RFC 9457** | `:batchGet` and `application/problem+json` Problem Details |

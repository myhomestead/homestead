# CEL, MCP & REST API Reference

Compact technical reference for Homestead's CEL expression language, all **36 built-in MCP tools**, and the AEP REST API surface.

---

## 1. CEL Reference

### Policy Context Variables (`actor`, `record`, `input`, `next`, `proposal`)

| Variable | Fields / Type | Available In |
| --- | --- | --- |
| `actor` | `kind` (`anonymous` \| `superuser` \| `user` \| `person` \| `app` \| `agent` \| `share`), `id`, `path`, `user`, `client`, `principal`, `role`, `groups`, `client_groups`, `scopes`, `is_authenticated`, `is_human`, `is_agent`, `is_superuser`, `origin_hook`, `trigger_depth` | All policy rules & hook filters |
| `record` | Existing record fields + envelope (`path`, `id`, `owner`, `created_by`, `create_time`, `update_time`, `etag`, `ext`) | `read`, `update`, `delete`, `approve`, `before_*`, `after_*` |
| `input` | Incoming request body or RFC 7396 merge patch | `create`, `update` |
| `next` | Candidate post-mutation record | `create`, `update`, `approve`, `before_*`, `after_*` |
| `changed_fields` | `list<string>` of top-level keys changed on `PATCH` | `update`, `approve`, `before_update`, `after_update` |
| `proposal` | `id`, `path`, `status`, `title`, `reason`, `policy_reason`, `proposed_by`, `acting_person`, `target_owner`, `approvers` | `approve.{allow,deny}` |

### Built-In CEL Functions & Operators

- **Policy helpers:**
  - `is_owner(actor, record)` — true if `record.owner == actor.principal` or `record.owner in actor.groups`.
  - `in_group(actor, "groups/finance")` — true if `actor.groups` contains the group (accepts `"finance"` or `"groups/finance"`).
  - `has_grant(actor, record, "read")` — true if an active, non-expired grant covers the actor on that record/collection.
- **Reference traversal:** Dotted access through `reference` fields up to depth 2 (`record.project.owner == actor.principal`); missing or unreadable references fail closed as `null`.
- **Standard operators & methods:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `in`, `has(x.y)`, `timestamp("2026-12-29T00:00:00Z")`, `.contains()`, `.startsWith()`, `.endsWith()`.

---

## 2. MCP Tools Reference

Homestead's Streamable HTTP MCP server (`/mcp`) exposes **36 built-in tools**, filtered dynamically by the caller's scopes, plus dynamic `action_<collection>_<name>` / `action_<id>` tools for Custom Actions with `expose_mcp: true`.

### Discovery & Schemas (5)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `describe_homestead` | Read | — | Overview of permitted collections, actions, and endpoints. |
| `list_schemas` | Read | — | List visible collection schemas, fields, and policies. |
| `create_schema` | Write | `name`, `fields`, `parent?`, `type_name?`, `id_prefix?`, `description?`, `policy?` | Register a new collection (may stage a Proposal). |
| `update_schema` | Write | `name`, `fields?`, `description?`, `policy?` | Update a collection schema or policy. |
| `delete_schema` | Write | `name`, `force?` | Delete a collection. |

### Records & Search (9)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `search_records` | Read | `query`, `collection?`, `filter?`, `mode?`, `fields?`, `recency_boost?`, `limit?` | Hybrid FTS5 + semantic search (permission-filtered & redacted). |
| `list_records` | Read | `collection`, `parent?`, `filter?`, `search?`, `search_mode?`, `order_by?`, `fields?`, `expand?`, `max_page_size?`, `page_token?` | List/query records with cursor pagination and `?expand=`. |
| `get_record` | Read | `path` | Fetch a single record by canonical path + its cross-record links. |
| `batch_get` | Read | `paths` (max 100) | Fetch up to 100 records in one call. |
| `list_revisions` | Read | `path`, `limit?` | Inspect AEP-162 revision history. |
| `create_record` | Write | `collection`, `body`, `parent?`, `id?`, `dry_run?` | Create a record (`200` or pending Operation). |
| `update_record` | Write | `path`, `patch`, `if_match?`, `dry_run?` | RFC 7396 JSON Merge Patch update. |
| `delete_record` | Write | `path`, `if_match?`, `force?`, `dry_run?` | Soft-delete record (defaults to `require_proposal` for agents). |
| `undelete_record` | Write | `path`, `if_match?` | Restore a soft-deleted record. |

### Links & Blobs (7)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `list_links` | Read | `path`, `rel?`, `direction?` | List typed cross-collection edges touching `path`. |
| `create_link` | Write | `from_path`, `relation`, `to_path` | Create a typed link between two records. |
| `delete_link` | Write | `from_path`, `relation`, `to_path` | Remove a typed link. |
| `list_blobs` | Read | `max_page_size?` | List visible content-addressed blobs (`blobs:read`). |
| `read_blob` | Read | `blob`, `max_chars?` | Read blob contents (`blobs:read`). |
| `inspect_blob` | Read | `blob`, `force?` | Extract OCR/PDF/plain text and metadata (`blobs:read`). |
| `upload_blob` | Write | `content_type`, `text?` \| `content_base64?`, `owner?` | Upload a content-addressed blob (`blobs:write`). |

### Proposals & Operations (5)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `propose_changes` | Write | `changes` (1–100), `title?`, `reason?`, `derived_from?` | Stage an atomic multi-op Proposal (supports `$ref:N`). |
| `revise_proposal` | Write | `proposal_id`, `changes`, `title?`, `reason?`, `note?` | Revise a `pending` or `needs_revision` proposal in place. |
| `list_operations` | Read | `done?`, `max_page_size?` | List caller's AEP-151 Operations. |
| `get_operation` | Read | `path` | Inspect Operation status, response, or error. |
| `cancel_operation` | Write | `path` | Cancel an in-progress Operation and withdraw its Proposal. |

### Permissions & Tokens (6)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `list_groups` | Read | — | List subject groups. |
| `list_grants` | Read | `subject?`, `resource?`, `effect?` | List visible resource grants. |
| `create_grant` | Write | `subject`, `resource`, `verbs?`, `effect?`, `fields?`, `condition?`, `expire_time?` | Create a grant (`grants:manage`, anti-escalation enforced). |
| `revoke_grant` | Write | `path` | Revoke a grant by ID or path. |
| `explain_policy` | Read | `verb`, `resource`, `actor?`, `input?` | Dry-run permission & hook simulator. |
| `attenuate_token` | Write | `scopes?`, `ttl_seconds?`, `expire_time?`, `cel_constraint?` | Mint a strictly narrower short-lived child token. |

### Brokered AI & Blueprints (4)

| Tool | Mode | Key Parameters | Purpose |
| --- | --- | --- | --- |
| `ai_generate` | Read | `prompt`, `system?`, `tier?`, `schema?`, `blobs?`, `max_tokens?` | Invoke brokered AI (`ai:use`; `+ ai:vision` & `blobs:read` for blobs). |
| `list_blueprints` | Read | — | List installed `homestead.yaml` blueprints. |
| `plan_blueprint` | Read | `manifest`, `options?` | Dry-run a blueprint diff, drift check, and security impact summary. |
| `propose_blueprint` | Write | `manifest`, `title?`, `reason?`, `options?` | Submit a blueprint apply as a human-reviewed Proposal. |

---

## 3. REST API Endpoints Overview

Every running Homestead instance also serves a live, schema-accurate OpenAPI 3.1 document at **`GET /v1/openapi.json`**.

### Core Data & Search

| Method & Path | Purpose |
| --- | --- |
| `GET /v1/openapi.json`, `GET /v1/types:typescript`, `GET /llms.txt` | Live OpenAPI 3.1, TypeScript codegen, and server LLM context |
| `GET/POST /v1/types`, `GET/PATCH/DELETE /v1/types/{name}` | Manage dynamic collection schemas & policies |
| `GET/POST /v1/{collection}`, `POST /v1/{collection}:batchGet` | List (`filter`, `order_by`, `max_page_size`, `page_token`, `expand`), Create (`?id=`), BatchGet |
| `GET/PATCH/DELETE /v1/{collection}/{id}` | Get (`?expand=`), RFC 7396 Merge Patch (`If-Match`), Soft Delete (`?force=true`) |
| `POST /v1/{collection}/{id}:undelete`, `GET /v1/{collection}/{id}/revisions` | Restore soft-deleted record; list revision history |
| `GET /v1/search`, `POST /v1/search:reindex` | Hybrid FTS5 + semantic search |
| `GET /v1/changes`, `GET /v1/changes:stream` | Ordered change feed & real-time SSE stream (`Last-Event-ID`) |
| `GET/POST/DELETE /v1/links` | Cross-record typed graph links |
| `GET/POST /v1/blobs`, `GET/DELETE /v1/blobs/{id}`, `:inspect`, `:reprocess` | Content-addressed files & media variants |

### Auth, Access, Proposals & Guardrails

| Method & Path | Purpose |
| --- | --- |
| `POST /v1/superusers:bootstrap`, `:signInWithPassword`, `GET/POST/DELETE /v1/superusers` | Operator bootstrap & management |
| `GET /v1/auth/config`, `GET/PATCH /v1/auth/settings`, `GET /v1/auth/me` | Auth configuration & active identity |
| `POST /v1/auth:{signUp,signInWithPassword,signOut,changePassword,requestPasswordReset,confirmPasswordReset}` | End-user authentication |
| `GET/POST /v1/groups`, `GET/POST /v1/groups/{id}/members`, `GET/POST /v1/grants` | Groups & per-resource grants |
| `POST /v1/tokens:attenuate`, `POST /v1/policies:explain` | Token attenuation & policy simulator |
| `GET/POST /v1/proposals`, `POST /v1/proposals/{id}:{approve,reject,requestChanges,revise,undo}` | Human-in-the-loop proposals |
| `GET /v1/operations`, `GET /v1/operations/{id}`, `POST /v1/operations/{id}:cancel` | AEP-151 Long-Running Operations |
| `GET/PATCH /v1/homestead/agent-guardrails`, `GET/PATCH /v1/apps/{id}/guardrails`, `GET /v1/mcp/sessions` | Kill switch, per-agent velocity limits, live MCP sessions |

### Automation, AI, Blueprints & Operations

| Method & Path | Purpose |
| --- | --- |
| `GET/POST /v1/workers`, `POST /v1/workers/{id}:{poll,rotateToken}` | Pull Workers |
| `GET/POST /v1/hooks`, `GET/POST /v1/actions`, `GET/POST /v1/schedules`, `POST /v1/schedules/{id}:trigger` | Hooks, Custom Actions & Cron Schedules |
| `GET /v1/invocations`, `POST /v1/invocations/{id}:{heartbeat,complete,fail,replay}` | Outbox execution & dead-letter replay |
| `GET /v1/ai/capabilities`, `POST /v1/ai:generate`, `GET/POST /v1/ai/openai/v1/{models,chat/completions}` | Brokered AI & OpenAI-compatible proxy |
| `GET /v1/blueprints`, `POST /v1/blueprints:{plan,apply}`, `GET /v1/blueprints:export` | Declarative Blueprint lifecycle |
| `POST /v1/homestead:{backup,verifyBackup,restore,restoreFromFolder}`, `GET /v1/backups`, `GET /v1/access-log`, `GET /v1/auth-events` | Encrypted backups, restore, and audit logs |

### AEP Standards Implemented

| Standard | Behavior in Homestead |
| --- | --- |
| **AEP-122** | Canonical resource paths (`expenses/ex8f3k2m`, `blobs/bl...`, `users/alex`) |
| **AEP-131–136** | Standard CRUD + custom colon methods (`:batchGet`, `:undelete`, `:explain`, `:approve`, `:undo`, custom actions) |
| **AEP-151** | Long-Running Operations (`202 Accepted` on Proposals and async Custom Actions) |
| **AEP-154** | `ETag` + `If-Match` optimistic concurrency |
| **AEP-158 / 160** | Cursor pagination (`max_page_size`, `page_token`) & CEL `filter` queries |
| **AEP-162 / 164** | Append-only revisions (`/revisions`) & soft delete (`:undelete`) |
| **AEP-231 / RFC 9457** | `:batchGet` & `application/problem+json` Problem Details |

# Architecture

Homestead is a **single-binary, AI-native Backend-as-a-Service (BaaS)** built in Rust on top of one SQLite database and the [AEP](https://aep.dev) REST standard.

---

## 1. Workspace Layout

1. **`crates/core` (`homestead-core`) — Storage & Policy Kernel**
   - Single SQLite database (`Store`) in WAL mode, content-addressed `blobs` stored beside the DB (`<db>.files/`), FTS5 full-text + vector semantic search, and an append-only `changes` audit and sync log.
   - Dynamic collection schemas (`collections` table) with field kinds `string`, `enum`, `number`, `integer`, `bool`, `timestamp`, `money`, `reference`, `array`, and `object`—supporting create-time defaults, JSON Schema constraints, and `immutable` fields.
   - Minimal built-in primitives: `users` (auth collection) and `blobs` (files), plus isolated `superusers`.
   - Auth v2 (`superusers`, `users`, Argon2id passwords, WebAuthn passkeys, external OAuth2/OIDC providers, RFC 8628 device flow, API tokens).
   - Permissions v2 (`groups` with `manager` roles, `grants`, collection & field CEL policies including `policy.approve`, field redaction, token attenuation, `policies:explain`), tri-state Proposals with revision loops and 1-click undo, and runtime agent guardrails (kill switch + per-agent rate limits).
   - Declarative `homestead.yaml` Blueprint manifest planner/applier/exporter.
   - Durable Lifecycle Hooks (`before_*`, `after_*`, `after_proposal_*`), Custom Actions (`sync` / `async`), Proactive Cron Schedules, Pull Workers, and a transactional outbox with lease fencing and retries.
   - Encrypted deduplicated backups (Argon2id + XChaCha20-Poly1305) with emergency recovery keys.

2. **`crates/server` (`homestead-server`) — Embeddable Rust Server**
   - AEP REST API (`/v1/*`), live OpenAPI 3.1 (`/v1/openapi.json`), live TypeScript typegen (`/v1/types:typescript`), `:batchGet`, `?expand=`, and bearer-only CORS.
   - Real-time SSE (`/v1/changes:stream`) with CEL filtering, field redaction, `Last-Event-ID` resumption, and instant revocation disconnect.
   - Streamable HTTP + SSE MCP server (`/mcp`) with OAuth 2.1, 36 built-in permission-filtered tools, dynamic `action_*` tools, custom MCP prompts, live resource subscriptions, and zero-polling proposal wakeups.
   - Brokered local-first AI service (`/v1/ai/*`) plus an OpenAI-compatible proxy (`/v1/ai/openai/v1/*`) supporting Ollama, LM Studio, OpenAI, Anthropic, and Gemini with privacy locks and quotas.
   - Hardened static frontend hosting (`--public-dir` and origin-isolated Blueprint UIs) with isolated `hs_admin` vs. `hs_session` cookies.
   - Embedded React + Tailwind v4 Admin Console (`crates/server/console/`, built from `web/`).
   - Public Rust library API (`Homestead`, `HomesteadBuilder`, `HomesteadHandle`, `LocalBeforeHook`, `LocalAfterChangeHook`, `LocalActionHandler`, `McpExtension`).

3. **`crates/homestead` (`homestead` binary) — Single-Binary Server & CLI**
   - Runs `homestead serve`, `homestead dev`, and `homestead up`, and manages superusers, Blueprints (`apply`, `export`, `blueprint`), collections, queries, search, codegen (`typegen`, `openapi`, `context`), policy explanations (`explain`), tokens, workers, hooks, actions, schedules, invocations, proposals, guardrails, MCP config, and backups.

4. **Companion Clients & Integrations**
   - `sdk/js` (`@myhomestead/sdk`) — zero-dependency JS/TS client SDK, offline IndexedDB cache, SSE `watch()`, and Pull Worker runner.
   - `integrations/slack` — Socket Mode Slack approval bot with bi-directional Block Kit diff cards.
   - `integrations/claude-code` — Claude Code plugin wiring MCP and the `homestead-handlers-and-ai` skill.
   - `desktop-macos/` — SwiftUI macOS menu-bar runner supervising `homestead serve` with native proposal notifications.

---

## 2. Unified Request & Mutation Pipeline

Every write—whether from REST, `@myhomestead/sdk`, the Console, CLI, MCP, or an embedded Rust handler—flows through one deterministic pipeline:

1. **Authenticate:** Resolve bearer token or session cookie into a server-verified `ActorContext` (including `is_agent` classification and cached transitive group closure).
2. **Guardrails check:** Enforce global `agent_mode` (`active` / `propose_only` / `read_only` / `paused`) and per-agent write/delete velocity limits.
3. **Validate schema:** Check field types, defaults, constraints, and `immutable` fields against the collection schema.
4. **Evaluate Permissions v2:** Compute `Allow`, `RequireProposal`, or `Deny` across token scopes, grants, collection rules, and field rules.
5. **Run `before_*` hooks:** Execute synchronous in-process Rust hooks, Pull Workers, HTTP webhooks, or built-in AI hooks (`allow`, `mutate`, `reject`, or `require_proposal`).
6. **Proposal gate:** If policy, guardrail, or a `before_*` hook returned `RequireProposal`, stage a `proposals/{id}` and return HTTP `202 Accepted` with an AEP-151 `operations/{id}` (`done: false`).
7. **Atomic SQLite commit:** Write the record, append to `changes`, update FTS5/search indexes, and enqueue matching `after_*` hook invocations in a single SQLite transaction.
8. **Broadcast:** Push live events to `/v1/changes:stream`, wake MCP SSE subscribers, and wake waiting Pull Workers.

---

## 3. API Conventions

Homestead follows [AEP](https://aep.dev):

- **Resource paths (AEP-122):** `{collection}/{id}` (e.g. `tasks/ta8f3k2m9q`). IDs are lowercase, start with a letter, and are at most 63 characters.
- **Updates (AEP-134 / AEP-154):** `PATCH` with RFC 7396 JSON Merge Patch and `If-Match` ETags.
- **Queries (AEP-158 / AEP-160):** `max_page_size`, `page_token`, CEL `filter`, `order_by`, and `expand`.
- **History & recovery (AEP-162 / AEP-164):** `{path}/revisions`, soft delete, and `:undelete`.
- **Errors (RFC 9457):** `application/problem+json` Problem Details.

---

## Related Guides

- [Getting Started](getting-started.md)
- [Blueprints & Static Hosting](blueprints-and-static-hosting.md)
- [API & JavaScript SDK](aep-client-sdk.md)
- [Authentication](auth-v2.md)
- [Permissions](permissions-v2.md)
- [Access, Proposals & Guardrails](access-and-proposals.md)
- [Hooks, Actions & Schedules](hooks-and-actions.md)
- [AI Agents & MCP](agents.md)
- [Brokered AI Service](app-ai-service.md)
- [Rust Library API](library-api.md)
- [Backups & Recovery](backups.md)

# Homestead Architecture

Status: active architecture. Everything described below is implemented in this workspace.

## Overview

Homestead is a **single-binary, AI-native Backend-as-a-Service (BaaS)** built in Rust on top of one SQLite database and the [AEP](https://aep.dev) REST standard.

### Workspace Crates

1. **`crates/core` (`homestead-core`)**: Storage & policy kernel.
   - Single SQLite database (`Store`) with WAL mode, content-addressed `blobs` stored beside the DB (`<db>.files/`), FTS5 full-text + vector semantic search, and an append-only `changes` audit/sync log.
   - Dynamic collection schemas (`collections` table) with field kinds: `string`, `enum`, `number`, `bool`, `timestamp`, `money`, `reference`, `array`, and `object`.
   - Built-in primitives only: `users` (auth collection) and `blobs` (files), plus isolated `superusers`.
   - Auth v2 (`superusers`, `users`, Argon2id passwords, WebAuthn passkeys, external OAuth2/OIDC providers, RFC 8628 device flow, API tokens).
   - Permissions v2 (`groups`, `grants`, collection & field CEL policies, field redaction, token attenuation, `policies:explain`) and tri-state Proposals / AEP-151 Operations.
   - Durable Lifecycle Hooks (`before_*` / `after_*`), Custom Actions (`sync` / `async`), Pull Workers, and transactional invocation outbox with lease fencing and retries.
   - Encrypted deduplicated backups (Argon2id + XChaCha20-Poly1305) with emergency recovery keys.

2. **`crates/server` (`homestead-server`)**: Embeddable Rust server library.
   - AEP REST API (`/v1/*`), live `x-aep-resource` OpenAPI 3.1 (`/v1/openapi.json`), live TypeScript SDK typegen (`/v1/types:typescript`), `:batchGet`, `?expand=`, and bearer-only CORS.
   - Real-time Server-Sent Events (`/v1/changes:stream`) with CEL filtering, Permissions v2 field redaction, `Last-Event-ID` cursor resumption, and live revocation disconnect.
   - Streamable HTTP + SSE MCP server (`/mcp`) with OAuth 2.1, resource subscriptions (`homestead://collections/*`, `homestead://records/*`, `homestead://operations/*`), zero-polling proposal wakeups, and dynamic custom action tools.
   - Brokered local-first AI service (`/v1/ai/*`) supporting Ollama, LM Studio, OpenAI-compatible, and Anthropic endpoints with privacy locks and quotas.
   - Embedded React + Tailwind v4 Console UI (`crates/server/console/`, built from `web/`).
   - Public Rust library API (`Homestead`, `HomesteadBuilder`, `HomesteadConfig`, `HomesteadHandle`, `LocalBeforeHook`, `LocalAfterChangeHook`, `LocalActionHandler`, `McpExtension`).
   - Remote Access client supporting LAN mDNS, `homestead-remote-control` E2E TLS relay, Cloudflare Tunnel, and Tailscale.

3. **`crates/homestead` (`homestead` binary)**: Single-binary server and CLI.
   - Runs `homestead serve` and manages superusers, login, collections, queries, search, TypeScript/OpenAPI codegen, tokens, workers, hooks, custom actions, invocations, MCP config, and backups.

4. **`crates/relay` (`homestead-remote-control` / `homestead-relay`)**: Zero-knowledge E2E-encrypted TLS SNI-splicing proxy.
   - Lets a private Homestead server be reached over public HTTPS without opening router ports; TLS terminates on the Homestead host so the relay only forwards ciphertext.

5. **`desktop-macos/`**: Thin SwiftUI macOS menu-bar runner.
   - Supervises `homestead serve`, provides native first-run superuser bootstrap or backup restore, 1-click Copy API/MCP URLs, Keep Mac Awake, Start at Login, and live server logs.

## Request & Mutation Pipeline

Every record write (`create`, `update`, `delete`) follows one deterministic pipeline:

1. **Authenticate** bearer token / session cookie into `Principal` (`Superuser`, `User`, or scoped `App`/agent token) and build `ActorContext` (including `is_agent` detection and nested group closure).
2. **Validate schema** against the collection definition in `Store`.
3. **Evaluate Permissions v2** (`Allow`, `RequireProposal`, or `Deny`) including collection policies, field policies, grants, and token CEL attenuation.
4. **Run `before_*` lifecycle hooks** (in-process Rust hooks, Pull Workers, or signed HTTP webhooks) which may `allow`, `mutate`, `reject`, or `require_proposal`.
5. **Proposal gate**: if either policy or a `before_*` hook returns `RequireProposal`, stage a `proposals/{id}` and return HTTP `202 Accepted` with an AEP-151 `operations/{id}` (`done: false`).
6. **Atomic SQLite commit**: write the record, append to `changes`, update FTS5 index, and enqueue matching `after_*` hook invocations into the transactional outbox in one transaction.
7. **Broadcast**: push real-time events to SSE `/v1/changes:stream` subscribers, MCP SSE sessions, and wake any online Pull Workers.

## API Conventions

Homestead follows [AEP](https://aep.dev):

- Resource paths: `{collection}/{id}` (e.g. `tasks/ta8f3k2m9q`). IDs are lowercase, start with a letter, and are at most 63 characters (AEP-122).
- Updates use `PATCH` with RFC 7396 JSON Merge Patch (AEP-134) and `If-Match` ETags (AEP-154).
- List endpoints accept `max_page_size`, `page_token`, `filter` (CEL subset, AEP-160), `order_by`, and `expand`.
- Soft delete and `:undelete` (AEP-164 / AEP-136), plus `{path}/revisions` (AEP-162).
- Errors use RFC 9457 Problem Details (`application/problem+json`).

## Related Docs

- [Getting Started](getting-started.md)
- [Rust Library API](library-api.md)
- [AEP Client SDK & OpenAPI](aep-client-sdk.md)
- [Auth v2](auth-v2.md)
- [Permissions v2](permissions-v2.md)
- [Access & Proposals](access-and-proposals.md)
- [Hooks & Custom Actions](hooks-and-actions.md)
- [AI Agents & MCP](agents.md)
- [Remote Access & Relay](frontdoor.md)
- [Backups & Recovery](backups.md)

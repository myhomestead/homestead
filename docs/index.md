# Welcome to Homestead

Homestead is an open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database. It serves web apps, mobile apps, and AI agents from the same store.

Define collections and rules once in `homestead.yaml` or through the API. Homestead creates an [AEP](https://aep.dev) REST API, live OpenAPI 3.1 spec, typed JavaScript and TypeScript SDK, real-time SSE streams, authentication, tri-state CEL permissions with human approvals, hooks, cron schedules, static frontend hosting, and an OAuth 2.1 MCP server.

---

## Start with a coding agent or your terminal

<!-- tabs:start -->
#### Paste into Claude Code, Cursor, or Codex

```text
Read https://myhomestead.dev/llms.txt and help me build a Homestead backend.
Use `homestead dev --open --typegen src/homestead.d.ts` with a declarative
`homestead.yaml` manifest, Permissions v2 CEL rules, and `@myhomestead/sdk`.
```

#### Start in your terminal

```sh
# Install Homestead on macOS or Linux
brew install myhomestead/tap/homestead

# Start a project-local backend with Admin Console and live TypeScript types
homestead dev --open --typegen src/homestead.d.ts
```
<!-- tabs:end -->

> [!TIP]
> Every documentation page has a **Copy as Markdown** button at the top. You can also point agents at [`/llms.txt`](https://myhomestead.dev/llms.txt) or [`/llms-full.txt`](https://myhomestead.dev/llms-full.txt). Against a running server, run `homestead context` to print your schemas, policies, and endpoints.

---

## Choose a starting path

<!-- cards:start -->
- [Quickstart](quickstart.md): Install Homestead, create a collection, and connect an app or AI agent in 5 minutes.
- [Tutorial: Expense approval agent](tutorial.md): Run the flagship demo to see MCP field redaction, 202 human approvals, approval rechecks, and Pull Workers.
- [How Homestead works](how-it-works.md): Read the request pipeline, on-disk layout, and design tradeoffs.
- [Recipes and cookbook](recipes.md): Copy working blueprints for multi-tenant SaaS, React approval queues, receipt OCR, public blogs, and nightly AI digests.
<!-- cards:end -->

---

## What ships in the single binary

| Area | Included capabilities |
| --- | --- |
| [Collections](collections.md) and [Search](querying-and-realtime.md) | Dynamic collections on SQLite (WAL), 10 field kinds, nested subcollections, cross-record links, content-addressed files, FTS5 and semantic search, SSE `watch()`, and offline IndexedDB sync. |
| [Auth](authentication.md) and [Permissions](permissions.md) | Isolated `superusers` and `users`, separate `hs_admin` and `hs_session` cookies, Argon2id, WebAuthn passkeys, OAuth2 and OIDC, groups, expiring grants, CEL policies, and field redaction. |
| [Agents](agents.md), [Approvals](approvals.md), and [Guardrails](guardrails.md) | OAuth 2.1 Streamable HTTP MCP server (`/mcp`) with 36 permission-filtered tools, tri-state `200`, `202`, and `403` writes, revision loops, kill switch, velocity limits, and one-click undo. |
| [Hooks](automation.md), [Workers](workers.md), and [AI](ai.md) | Synchronous `before_*` hooks, durable outbox `after_*` and proposal hooks, Custom Actions, cron schedules, Pull Workers, signed webhooks, and an OpenAI-compatible AI proxy. |
| [Blueprints](blueprints.md), [Production](production.md), and [Rust](rust-library.md) | Declarative `homestead.yaml` Blueprints, static frontend hosting (`--public-dir`), encrypted deduplicated [backups](backups.md), and a Rust embedding API (`Homestead::builder`). |

# Welcome to Homestead

Homestead is an **open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database**—built for both web/mobile apps and AI agents.

Define your collections and rules once in `homestead.yaml` or via API, and Homestead gives you a standard [AEP](https://aep.dev) REST API, live OpenAPI 3.1, a typed JavaScript/TypeScript SDK, real-time SSE streams, authentication, tri-state CEL permissions with human approvals, proactive hooks and cron schedules, static frontend hosting, and a native OAuth 2.1 MCP server.

---

## Start with Your Coding Agent — or Your Terminal

<!-- tabs:start -->
#### Paste into Claude Code / Cursor / Codex

```text
Read https://myhomestead.dev/llms.txt and help me build a Homestead backend.
Use `homestead dev --open --typegen src/homestead.d.ts` with a declarative
`homestead.yaml` manifest, Permissions v2 CEL rules, and `@myhomestead/sdk`.
```

#### Start in Your Terminal

```sh
# Install Homestead (macOS / Linux)
brew install myhomestead/tap/homestead

# Boot a project-local backend with Admin Console + live TypeScript types
homestead dev --open --typegen src/homestead.d.ts
```
<!-- tabs:end -->

> [!TIP]
> Every page in these docs has a **Copy as Markdown** button at the top, plus a curated LLM index at [`/llms.txt`](https://myhomestead.dev/llms.txt) and a single-file corpus at [`/llms-full.txt`](https://myhomestead.dev/llms-full.txt). Against a live server, run `homestead context` to dump your own project's schemas, policies, and endpoints.

---

## Choose Your Path

<!-- cards:start -->
- [Quickstart](quickstart.md) — Install Homestead, create your first collection, and connect an app or AI agent in 5 minutes.
- [Tutorial: Expense Approval Agent](tutorial.md) — Watch MCP field redaction, 202 human approvals, `recheck_on_approval`, and Pull Workers work together end-to-end.
- [How Homestead Works](how-it-works.md) — Understand the single-binary SQLite pipeline and when Homestead is (and isn't) the right tool.
- [Recipes & Cookbook](recipes.md) — Copy-pasteable blueprints for multi-tenant SaaS, React approval queues, receipt OCR, public blogs, and nightly AI digests.
<!-- cards:end -->

---

## What's Inside the Single Binary

| Area | Included Out of the Box |
| --- | --- |
| **[Collections](collections.md) & [Search](querying-and-realtime.md)** | Dynamic collections on SQLite (WAL), 10 field kinds, nested subcollections, cross-record links, content-addressed files, FTS5 + semantic search, SSE `watch()`, and offline IndexedDB sync. |
| **[Auth](authentication.md) & [Permissions](permissions.md)** | Isolated `superusers` vs. `users`, separate `hs_admin` / `hs_session` cookies, Argon2id, WebAuthn passkeys, OAuth2/OIDC, groups, expiring grants, CEL policies, and field redaction. |
| **[Agents](agents.md), [Approvals](approvals.md) & [Guardrails](guardrails.md)** | Built-in OAuth 2.1 Streamable HTTP MCP server (`/mcp`) with 36 permission-filtered tools, tri-state `200`/`202`/`403` writes, revision loops, kill switch, velocity limits, and 1-click undo. |
| **[Hooks](automation.md), [Workers](workers.md) & [AI](ai.md)** | Synchronous `before_*` hooks, durable outbox `after_*` & proposal hooks, Custom Actions, cron schedules, Pull Workers, signed webhooks, and an OpenAI-compatible AI proxy. |
| **[Blueprints](blueprints.md), [Production](production.md) & [Rust](rust-library.md)** | Declarative `homestead.yaml` Blueprints, static frontend hosting (`--public-dir`), encrypted deduplicated [backups](backups.md), and a Rust embedding API (`Homestead::builder`). |

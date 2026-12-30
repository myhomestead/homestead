# How Homestead works

Homestead puts a Backend-as-a-Service and an AI agent runtime into one Rust binary and one SQLite file. This page explains the request pipeline, the repository layout, and the tradeoffs behind those choices.

---

## The request pipeline

Requests arrive from `@myhomestead/sdk`, `curl`, the Admin Console, Pull Workers, embedded Rust routes, or AI agents on `/mcp`. Every request runs through one pipeline:

```text
  Web/Mobile SDK  •  MCP (/mcp)  •  REST (/v1/*)  •  Workers
                              │
                              ▼
             ┌────────────────────────────────┐
             │ 1. Authenticate (ActorContext) │
             │ 2. Guardrails (kill switch)    │
             │ 3. Validate Schema (10 kinds)  │
             │ 4. Permissions v2 (CEL/grants) │
             │ 5. before_* Hooks (AI/Worker)  │
             └───────────────┬────────────────┘
                             │
              ┌──────────────┴──────────────┐
              ▼ (Allow: 200 OK)             ▼ (Proposal: 202)
  ┌───────────────────────┐     ┌───────────────────────────┐
  │ 6a. Atomic SQLite WAL │     │ 6b. Stage proposals/{id}  │
  │  • Record + revision  │     │  • Return AEP-151 Op      │
  │  • FTS5 / search idx  │     │  • Human Review Inbox     │
  │  • Changes + outbox   │     │  • SSE wakeup on decision │
  └───────────┬───────────┘     └───────────────────────────┘
              ▼
  ┌───────────────────────┐
  │ 7. Broadcast & Run    │
  │  • SSE /v1/changes    │
  │  • MCP notifications  │
  │  • Workers / Webhooks │
  └───────────────────────┘
```

Every client passes through the same policy and lifecycle engine. An AI agent cannot bypass a redaction rule or approval gate by calling REST instead of MCP. Your web UI also receives every committed agent edit over SSE.

---

## When Homestead fits, and when it does not

Like PocketBase, Homestead makes strict architectural tradeoffs to stay in one binary.

### Good fits

- **Apps with AI agents in the workflow.** Data modeling, auth, files, SSE sync, static hosting, and MCP approval controls run in one process.
- **Internal tools, ops apps, and team SaaS.** Multi-tenant groups, expiring grants, `policy.approve` rules, review queues (Admin Console, CLI, Slack, macOS), and one-click undo come built in.
- **Self-hosted and local-first deployments.** Homestead runs on a \$5 VPS, a home server, a laptop, or a Docker container. All data stays in one SQLite file with encrypted deduplicated backups.
- **Declarative, version-controlled backends.** You can keep schemas, policies, hooks, schedules, and MCP prompts in `homestead.yaml` and deploy safe diffs with `homestead apply`.

### Deliberate tradeoffs

- **Single-node SQLite (WAL), not horizontally sharded Postgres.** Homestead scales vertically to tens of thousands of reads per second and millions of rows on one machine. If you need multi-region active-active write sharding across many database nodes, choose a distributed SQL database instead.
- **No embedded JavaScript VM.** Homestead does not run untrusted JavaScript inside the server process. Run custom logic with zero-worker AI handlers, outbound Pull Workers in any language, signed HTTP webhooks, or in-process Rust traits (`Homestead::builder`).
- **Two built-in data collections (`users` and `blobs`).** Every other collection is dynamic. Server operators (`superusers`) live in a separate table and never appear in `GET /v1/users` or agent tokens.
- **AEP REST conventions everywhere.** Resource paths use `{collection}/{id}` with lowercase, letter-prefixed IDs up to 63 characters. Updates use `PATCH` with RFC 7396 JSON Merge Patch and `ETag` / `If-Match`. Errors return RFC 9457 `application/problem+json`. Pending approvals return AEP-151 `202 Accepted` Operations.

---

## Workspace layout

The repository splits into three Rust crates and four companion clients:

| Component | Path | Responsibility |
| --- | --- | --- |
| Core kernel | `crates/core` (`homestead-core`) | SQLite `Store` (WAL), content-addressed blobs (`<db>.files/`), FTS5 and semantic search, Auth v2, Permissions v2 CEL engine, Proposals, Guardrails, Blueprint planner and exporter, Hooks, Actions, Schedules, transactional outbox, and encrypted backups. |
| Server and library | `crates/server` (`homestead-server`) | Axum HTTP server, AEP REST `/v1/*`, live OpenAPI 3.1, TypeScript typegen, SSE `/v1/changes:stream`, Streamable HTTP MCP `/mcp`, brokered AI and OpenAI proxy, static hosting, embedded Admin Console, and `Homestead::builder`. |
| CLI binary | `crates/homestead` (`homestead-cli`) | The `homestead` executable (`serve`, `dev`, `up`, `apply`, `export`, `query`, `search`, `explain`, `guardrails`, `proposal`, `backup`, and management subcommands). |
| Companion tools | `sdk/js`, `integrations/slack`, `integrations/claude-code`, `desktop-macos` | Zero-dependency `@myhomestead/sdk`, Socket Mode Slack approval bot, Claude Code plugin, and macOS menu-bar runner. |

---

## On-disk layout

By default, `homestead serve` writes to `~/homestead/data/` and `homestead dev` writes to `./.homestead/data/`:

```text
~/homestead/data/
├── homestead.db           # SQLite DB (data, auth, FTS5, outbox)
├── homestead.db-wal       # SQLite Write-Ahead Log
├── homestead.db.files/    # Content-addressed blobs + variants
└── homestead.db.backups/  # Encrypted .hsbackup & .hsblob store
```

Moving a server means moving one directory or restoring one encrypted `.hsbackup` file.

---

## Next steps

<!-- cards:start -->
- [Collections, relations, and files](collections.md): Model your data with 10 field kinds, nested collections, links, and blobs.
- [Permissions and multi-tenancy](permissions.md): See how scopes, grants, and CEL policies compose in one lattice.
- [Going to production](production.md): Run Homestead behind Caddy, nginx, Cloudflare Tunnel, or Docker.
<!-- cards:end -->

# How Homestead Works

Homestead packs an entire Backend-as-a-Service and AI agent runtime into **one Rust binary** and **one SQLite file**. Understanding its request pipeline—and its deliberate tradeoffs—helps you design cleaner apps and safer agents.

---

## The Mental Model

Whether a request arrives from your React app (`@myhomestead/sdk`), a `curl` script, the Admin Console, a Pull Worker, an embedded Rust route, or an AI agent over `/mcp`, it passes through **one single deterministic pipeline**:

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

Because **every client hits the same policy and lifecycle engine**, an AI agent can never bypass a redaction rule or approval gate by calling REST instead of MCP, and your React UI automatically reflects every agent edit in real time over SSE.

---

## How to Use Homestead (Opinionated Guidance)

Inspired by single-binary tools like PocketBase, Homestead is intentionally opinionated. Knowing what it excels at—and where it draws boundaries—will save you time.

### What Homestead Is Built For

- **Full-stack web and mobile apps with AI agents in the loop:** You get data modeling, auth, files, real-time sync, static hosting, and native MCP/approval controls in one deployable binary.
- **Internal tools, ops hubs, and team SaaS:** Multi-tenant groups, expiring grants, `policy.approve` workflows, Slack/CLI/Console review queues, and 1-click undo out of the box.
- **Local-first and self-hosted deployments:** Run on a \$5 VPS, a home server, a developer laptop, or a Docker container—backed by one SQLite file and encrypted deduplicated backups.
- **Declarative, version-controlled backends:** Keep your entire schema, policy, hook, schedule, and prompt setup in `homestead.yaml` and sync changes safely with `homestead apply`.

### Keep in Mind (Deliberate Tradeoffs)

- **Single-node SQLite (WAL mode), not horizontally sharded Postgres:** Homestead scales vertically to tens of thousands of reads/sec and millions of records on one machine with sub-millisecond local I/O. If you need multi-region active-active write sharding across dozens of database servers, use a distributed SQL database instead.
- **No embedded JavaScript VM:** Instead of running untrusted JS inside the database process, Homestead runs custom logic via **zero-worker AI handlers** (for classification/extraction/drafting), **Pull Workers** (any language over outbound long-poll, no open port), **signed HTTP webhooks**, or **in-process Rust traits** (`Homestead::builder`).
- **Two built-in primitives (`users` and `blobs`):** Every other table is a dynamic collection you define. Server operators (`superusers`) live in a separate table and never leak into app user lists or agent tokens.
- **AEP REST conventions everywhere:** Resource paths are `{collection}/{id}` (lowercase, letter-prefixed IDs up to 63 chars), updates use `PATCH` with RFC 7396 JSON Merge Patch + `ETag`/`If-Match`, errors return RFC 9457 `application/problem+json`, and long-running approvals return AEP-151 `202 Accepted` Operations.

---

## Inside the Workspace

If you embed Homestead in Rust or contribute to the project, the codebase is organized into three crates plus companion clients:

| Component | Path | Responsibility |
| --- | --- | --- |
| **Core kernel** | `crates/core` (`homestead-core`) | SQLite `Store` (WAL), content-addressed `blobs` (`<db>.files/`), FTS5 + semantic search, Auth v2, Permissions v2 CEL engine, Proposals, Guardrails, Blueprint planner/exporter, Hooks/Actions/Schedules/Outbox, and encrypted backups. |
| **Server & library** | `crates/server` (`homestead-server`) | Axum HTTP server, AEP REST `/v1/*`, live OpenAPI 3.1, TypeScript typegen, SSE `/v1/changes:stream`, Streamable HTTP MCP `/mcp`, brokered AI + OpenAI proxy, static hosting, embedded Admin Console, and `Homestead::builder`. |
| **CLI binary** | `crates/homestead` (`homestead-cli`) | The single `homestead` binary (`serve`, `dev`, `up`, `apply`, `export`, `query`, `search`, `explain`, `guardrails`, `proposal`, `backup`, and more). |
| **Companion tools** | `sdk/js`, `integrations/slack`, `integrations/claude-code`, `desktop-macos` | Zero-dependency `@myhomestead/sdk`, Socket Mode Slack approval bot, Claude Code plugin, and macOS menu-bar runner. |

---

## On-Disk Layout

By default, `homestead serve` stores everything under `~/homestead/data/` (and `homestead dev` uses `./.homestead/data/`):

```text
~/homestead/data/
├── homestead.db           # SQLite DB (data, auth, FTS5, outbox)
├── homestead.db-wal       # SQLite Write-Ahead Log
├── homestead.db.files/    # Content-addressed blobs + variants
└── homestead.db.backups/  # Encrypted .hsbackup & .hsblob store
```

Moving or backing up your entire backend is moving one directory—or restoring a single encrypted `.hsbackup` archive.

---

## Next Steps

<!-- cards:start -->
- [Collections, Relations & Files](collections.md) — Model your data with 10 field kinds, nested collections, links, and blobs.
- [Permissions & Multi-Tenancy](permissions.md) — See how scopes, grants, and CEL policies compose in one lattice.
- [Going to Production](production.md) — Run Homestead behind Caddy, nginx, Cloudflare Tunnel, or Docker.
<!-- cards:end -->

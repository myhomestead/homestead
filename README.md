# Homestead

**A backend where apps and AI agents share one SQLite database — under rules you control, with human approval when needed.**

**[Website & Docs (myhomestead.dev)](https://myhomestead.dev/docs/)** · **[Quickstart](https://myhomestead.dev/docs/quickstart/)** · **[Expense Agent Tutorial](https://myhomestead.dev/docs/tutorial/)** · **[llms.txt](https://myhomestead.dev/llms.txt)** · **MIT License**

Homestead is an open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database: dynamic collections with a standard [AEP](https://aep.dev) REST API, live OpenAPI 3.1, declarative `homestead.yaml` Blueprints & static SPA hosting, real-time SSE streams, Auth v2 (isolated superusers, passkeys, OAuth2/OIDC, RFC 8628 device flow), tri-state CEL permissions with human-in-the-loop Proposals (revision loops, 1-click undo, multi-tenant `policy.approve`, and a live emergency kill switch), Pull Workers & zero-worker AI hooks/cron schedules, an OpenAI-compatible AI proxy, a 36-tool OAuth 2.1 MCP server, and encrypted deduplicated backups.

---

## Key Capabilities

- **Single SQLite Vault, AEP REST & Live OpenAPI 3.1:** Define collections dynamically via `homestead.yaml`, the Admin Console, CLI, REST, or MCP. Every collection gets AEP CRUD, CEL filtering (`filter`), ordering, cursor pagination, `:batchGet`, `?expand=`, links, revisions, soft-delete/`:undelete`, and hybrid FTS5 + semantic search.
- **Declarative Blueprints (`homestead.yaml`) & Static Hosting:** Declare schemas, CEL policies, groups, hooks, schedules, MCP prompts, seed records, and a static frontend in one file and launch with `homestead up` or `homestead dev`. Host any SPA with `--public-dir` (Admin Console moves to `/_/` with isolated `hs_admin` vs. `hs_session` cookies and a zero-config browser SDK).
- **Agent-Native MCP Server (36 Tools) & Tri-State Proposals:** Connect Claude Code, Cursor, or any MCP client to `/mcp` with Streamable HTTP, permission-filtered discovery, and zero-polling SSE wakeups (`homestead://operations/*`). Tri-state CEL policies return `200 OK` (allow), `202 Accepted` (stage a Proposal + AEP-151 Operation), or `403 Forbidden` (deny).
- **Human Review, Revision Loops, 1-Click Undo & Emergency Kill Switch:** Review diffs in the Console **Review Inbox**, CLI (`homestead proposal`), [Slack bot](integrations/slack/README.md), or [macOS menu-bar app](desktop-macos/README.md). Route approvals to group managers or custom `policy.approve` CEL rules, request agent revisions (`needs_revision` → `revise_proposal`), undo approved writes in one click, cap per-agent write rates, or flip all agents to `propose_only` / `read_only` / `paused` live.
- **Zero-Worker AI Hooks, Proactive Schedules, Pull Workers & OpenAI Proxy:** Attach `before_*` / `after_*` / proposal hooks, typed Custom Actions (auto-exposed to MCP), and cron schedules (`homestead schedule`) powered by built-in brokered AI (Ollama, LM Studio, or cloud), outbound Pull Workers in any language (zero public ports), or signed HTTP webhooks—plus an OpenAI-compatible proxy at `/v1/ai/openai/v1/*`.
- **Embeddable Rust Library + Zero-Dependency JS/TS SDK:** Embed Homestead in Rust via `homestead-server` (`Homestead::builder` / `HomesteadHandle`), or use `@myhomestead/sdk` (zero-config browser client, OAuth 2.1 PKCE, offline IndexedDB sync, SSE `watch()`, Pull Worker runner, and live `homestead typegen`).

---

## Quick Start

### 1. Install Homestead

```sh
# macOS & Linux (Homebrew)
brew install myhomestead/tap/homestead

# macOS & Linux (shell installer)
curl -fsSL https://myhomestead.dev/install.sh | sh

# Windows (Scoop or PowerShell installer)
scoop bucket add myhomestead https://github.com/myhomestead/scoop-bucket && scoop install homestead
# or: irm https://myhomestead.dev/install.ps1 | iex

# Cargo (prebuilt via cargo-binstall, or compile from crates.io)
cargo binstall homestead-cli
cargo install homestead-cli

# Nix
nix run github:myhomestead/homestead -- serve --open

# Docker (linux/amd64 & linux/arm64)
docker run -p 8787:8787 -v homestead-data:/data ghcr.io/myhomestead/homestead:latest
```

Prebuilt archives and SHA-256 checksums are published on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

### 2. Start the server (or boot a Blueprint)

```sh
# Start a fresh server and open the Admin Console (http://localhost:8787)
homestead serve --open

# Or boot a declarative full-stack Blueprint in one command
homestead up examples/starter-tasks-blueprint --open

# Or start a project-local dev loop with hot-reload on homestead.yaml + live types
homestead dev --open --typegen src/homestead.d.ts
```

On first run of `homestead serve`, Homestead prints a one-time setup code and opens the Admin Console to create your initial superuser (or set `HOMESTEAD_SUPERUSER_EMAIL` and `HOMESTEAD_SUPERUSER_PASSWORD` for headless bootstrap). Your SQLite database and blobs live in `~/homestead/data/` by default (override with `--dir`, `--db`, or `HOMESTEAD_DIR`).

*(An experimental SwiftUI macOS menu-bar runner with native proposal notifications is also available to build from source in [`desktop-macos/`](desktop-macos/README.md).)*

### 3. Install the SDK & connect AI agents

```sh
npm install @myhomestead/sdk
```

```sh
homestead login --hub http://localhost:8787 --email admin@example.com --password '...'
homestead mcp                                  # print Claude Code / Cursor MCP config
homestead collection create tasks --fields '[{"name":"title","kind":"string","required":true}]'
homestead query tasks --filter 'title != ""'
homestead typegen --out src/homestead.d.ts     # generate live TypeScript definitions
homestead context                              # dump live schemas & policies for coding agents
homestead explain --verb update --resource tasks/ta1 --actor apps/my-agent
homestead guardrails set --mode propose_only   # flip global agent guardrail live
homestead backup now                           # create an encrypted deduplicated backup
```

### 4. Try the 60-Second Flagship Demo

See the full permission → field redaction → proposal → human approval (`recheck_on_approval`) → Pull Worker retry & deduplication → activity trail loop running live:

```sh
node examples/expense-approval-agent/demo.mjs
# Or explore the Blueprint interactively in the Console:
homestead up examples/expense-approval-agent --open
```

See [`examples/expense-approval-agent/`](examples/expense-approval-agent/README.md) for the `homestead.yaml` Blueprint, repeatable setup script, idempotent worker, and automated regression test.

---

## Documentation

Full searchable docs (plus `llms.txt` and raw `.md` mirrors) are live at **[myhomestead.dev/docs](https://myhomestead.dev/docs/)**:

| Guide | What's inside |
| --- | --- |
| [Welcome](docs/index.md) · [Quickstart](docs/quickstart.md) | 5-minute install, `homestead dev` / `serve` / `up`, first collection, SDK & MCP connection |
| [Tutorial: Expense Approval Agent](docs/tutorial.md) | Guided walkthrough: Blueprint, MCP redaction, 202 proposals, `recheck_on_approval`, retry-safe Pull Worker |
| [How Homestead Works](docs/how-it-works.md) | Single-binary SQLite request pipeline, architectural tradeoffs, workspace layout |
| [Collections, Relations & Files](docs/collections.md) | 10 field kinds & constraints, defaults, `immutable`, nested subcollections, links, content-addressed blobs |
| [Querying, Search & Realtime](docs/querying-and-realtime.md) | CEL filters, cursor pagination, `?expand=`, `:batchGet`, hybrid FTS5 + semantic search, SSE `watch()`, offline sync |
| [Authentication & Tokens](docs/authentication.md) | Isolated `superusers` & cookies, `users`, Argon2id, passkeys, OAuth2/OIDC, PKCE, device flow, token attenuation |
| [Permissions & Multi-Tenancy](docs/permissions.md) | Nested `groups` & managers, `grants`, collection/field CEL policies, field redaction, opt-in public rules, `homestead explain` |
| [AI Agents & MCP](docs/agents.md) | Streamable HTTP `/mcp`, 36 permission-filtered tools, Claude Code plugin, SSE wakeups, custom MCP prompts |
| [Human-in-the-Loop Approvals](docs/approvals.md) | Tri-state `200` / `202` / `403`, revision loops (`needs_revision`), multi-tenant `policy.approve`, Console/CLI/Slack/macOS |
| [Guardrails, Kill Switch & Undo](docs/guardrails.md) | Global `agent_mode` kill switch, per-agent velocity limits, Agent Activity feed, 1-click & bulk undo |
| [Hooks, Actions & Schedules](docs/automation.md) | `before_*` / `after_*` / proposal hooks, zero-worker AI handlers, Custom Actions, proactive cron schedules |
| [Pull Workers & Webhooks](docs/workers.md) | Outbound `hbw_` Pull Workers (zero public ports), HMAC-SHA256 webhooks, `invocation_id` deduplication, dead-letter replay |
| [Brokered AI & OpenAI Proxy](docs/ai.md) | Local Ollama / LM Studio & cloud routing (`fast` / `smart` / `vision`), `/v1/ai/openai/v1/*`, `local_only` locks, quotas |
| [Blueprints & Static Hosting](docs/blueprints.md) | `homestead.yaml` (`up`, `dev`, `apply`, `export`), conflict/security guards, `--public-dir` hosting & origin isolation |
| [Going to Production](docs/production.md) | Caddy, nginx, Cloudflare Tunnel, Tailscale, Docker Compose, `systemd`, SQLite sizing, security checklist |
| [Backups & Recovery](docs/backups.md) | Encrypted deduplicated snapshots (Argon2id + XChaCha20-Poly1305), recovery keys, verification, restore |
| [Embedding in Rust](docs/rust-library.md) | `Homestead::builder`, `HomesteadHandle`, in-process Rust hooks/actions, and `McpExtension` |
| [Recipes & Cookbook](docs/recipes.md) | 5 copy-paste patterns: multi-tenant SaaS, React approval inbox, receipt OCR, public blog, nightly AI digest |
| **Reference:** [SDK](docs/reference/sdk.md) · [CLI & YAML](docs/reference/cli-and-yaml.md) · [CEL, MCP & REST](docs/reference/api-cel-mcp.md) · [Troubleshooting](docs/troubleshooting.md) | Complete `@myhomestead/sdk`, CLI flags, `homestead.yaml` v1 schema, 36 MCP tools, REST endpoints, and FAQ |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | `homestead-core`: SQLite store, dynamic schemas, FTS5 + semantic search, CEL filter & policy engine, Auth v2, Permissions v2, Proposals/LROs, Guardrails, Blueprints, Hooks/Actions/Schedules, and encrypted backups |
| `crates/server` | `homestead-server`: embeddable Rust server — AEP REST API, live OpenAPI 3.1, SSE streams, Streamable HTTP MCP server, brokered AI + OpenAI proxy, static hosting, and embedded Console UI |
| `crates/homestead` | `homestead`: single-binary server & CLI (`serve`, `dev`, `up`, `apply`, `export`, `blueprint`, `superuser`, `login`, `collections`, `query`, `search`, `typegen`, `openapi`, `context`, `explain`, `token`, `proposal`, `guardrails`, `worker`, `hook`, `action`, `schedule`, `invocation`, `mcp`, `backup`) |
| `examples/expense-approval-agent` | Runnable flagship end-to-end example (Blueprint, setup, MCP reads, proposals, approval recheck, retry-safe Pull Worker, activity trail) |
| `examples/starter-tasks-blueprint` | Single-command full-stack Blueprint (`homestead.yaml` + hosted static UI) |
| `sdk/js` | `@myhomestead/sdk`: zero-dependency JS/TS AEP client SDK with offline cache, SSE `watch()`, Auth v2, and Pull Worker runner |
| `web` | React + Vite + Tailwind v4 source for the embedded Admin Console (`crates/server/console/`) |
| `website` | Public website and Starlight documentation (`myhomestead.dev`) |
| `desktop-macos` | SwiftUI macOS menu-bar runner supervising `homestead serve` with live proposal notifications ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `integrations/claude-code` | Claude Code plugin & MCP configuration for Homestead ([`integrations/claude-code/README.md`](integrations/claude-code/README.md)) |
| `integrations/slack` | Slack Socket Mode approval bot for real-time proposal notifications and Approve/Reject actions ([`integrations/slack/README.md`](integrations/slack/README.md)) |

---

## Running Checks & Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p homestead-cli --bin homestead && node --test examples/expense-approval-agent/demo.test.mjs
npm --prefix web run typecheck && npm --prefix web run build:console
npm --prefix sdk/js test && npm --prefix integrations/slack test && make lint-js
node --test e2e/harness.test.mjs
npm --prefix website run build
HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos
```

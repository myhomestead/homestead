# Homestead

**Single-binary SQLite Backend-as-a-Service for apps and AI agents.**

Give your web apps, mobile apps, and AI agents one SQLite database with a standard REST API, a built-in 36-tool MCP server, CEL field redaction, and database-enforced human approvals (`202 Accepted`) with a live kill switch and one-click undo.

**[Website and docs](https://myhomestead.dev/docs/)** · **[Quickstart](https://myhomestead.dev/docs/quickstart/)** · **[Expense agent tutorial](https://myhomestead.dev/docs/tutorial/)** · **[llms.txt](https://myhomestead.dev/llms.txt)** · **[Discussions](https://github.com/myhomestead/homestead/discussions)** · **MIT License**

![Homestead live demo: AI agent writes over MCP, $18 commits with 200 OK, $1,850 pauses with 202 Accepted in Review Inbox, Pull Worker runs on approval, and global kill switch toggles live](docs/assets/homestead-demo.gif)

---

## Try it in 30 seconds (no clone needed)

Install the single binary and launch a live Blueprint directly from GitHub:

```sh
# 1. Install Homestead (macOS and Linux)
brew install myhomestead/tap/homestead
# or: curl -fsSL https://myhomestead.dev/install.sh | sh

# 2. Boot a full-stack app + Admin Console (at /_/) in one command
homestead up github:myhomestead/homestead/examples/starter-tasks-blueprint --open

# Or inspect the Expense Approval Agent Blueprint (collections, CEL policies, hooks)
homestead up github:myhomestead/homestead/examples/expense-approval-agent --open
```

<details>
<summary>More install options (Windows, Cargo, Nix, Docker, JS/TS SDK)</summary>

```sh
# Windows (Scoop or PowerShell)
scoop bucket add myhomestead https://github.com/myhomestead/scoop-bucket && scoop install homestead
# or: irm https://myhomestead.dev/install.ps1 | iex

# Cargo (prebuilt via cargo-binstall, or compile from crates.io)
cargo binstall homestead-cli
cargo install homestead-cli

# Nix
nix run github:myhomestead/homestead -- serve --open

# Docker (linux/amd64 and linux/arm64)
docker run -p 8787:8787 -v homestead-data:/data ghcr.io/myhomestead/homestead:latest

# JavaScript and TypeScript SDK (zero dependencies)
npm install @myhomestead/sdk
```

Prebuilt archives and SHA-256 checksums are published on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

</details>

---

## How it works in 20 lines of YAML

Declare collections, CEL field redaction, human approval gates, hooks, schedules, and static hosting in one `homestead.yaml` file and run `homestead dev --open`:

```yaml
api_version: homestead/v1
blueprint:
  id: expense-tracker
  name: Team Expense Tracker

collections:
  expenses:
    fields:
      - { name: merchant, kind: string, required: true }
      - { name: amount, kind: number, required: true, minimum: 0 }
      - { name: status, kind: enum, values: [submitted, approved, rejected], default: submitted }
      - { name: internal_audit_note, kind: string }
    policy:
      default_posture: owner_and_grants
      update:
        # Routine agent edits commit (200 OK). Status changes or >$100 pause for human review (202 Accepted).
        require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
      delete:
        require_proposal: "actor.is_agent"
      fields:
        internal_audit_note:
          read: "!actor.is_agent"
          write: "!actor.is_agent"
```

Connect Claude Code, Cursor, or any Streamable HTTP MCP client to `http://localhost:8787/mcp`:

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

---

## What is included

| Capability | Details |
| --- | --- |
| **Single SQLite vault and REST API** | Dynamic collections with [AEP](https://aep.dev) REST endpoints, live OpenAPI 3.1 (`/v1/openapi.json`), CEL filtering, cursor pagination, `?expand=`, `:batchGet`, revisions, soft-delete, links, content-addressed blobs, and hybrid FTS5 and semantic search. |
| **Native MCP server (36 tools)** | OAuth 2.1 Streamable HTTP server at `/mcp` with permission-filtered tool discovery, SSE wakeups (`homestead://operations/*`), custom MCP prompts, and a [Claude Code plugin](integrations/claude-code/README.md). |
| **Tri-state approvals and guardrails** | CEL policies return `200 OK` (allow), `202 Accepted` (stage a Proposal and AEP-151 Operation), or `403 Forbidden` (deny). Review diffs in the Admin Console, CLI, [Slack bot](integrations/slack/README.md), or [macOS menu-bar app](desktop-macos/README.md), request revisions, undo writes in one click, cap agent write rates, or flip the global kill switch live. |
| **Hooks, Pull Workers, and AI proxy** | `before_*`, `after_*`, and proposal hooks, typed Custom Actions (auto-exposed to MCP), cron schedules, outbound Pull Workers in any language (no public port needed), zero-worker AI hooks, and an OpenAI-compatible proxy (`/v1/ai/openai/v1/*`) backed by Ollama, LM Studio, or cloud models. |
| **Blueprints and static hosting** | Version-control your backend in `homestead.yaml` (`homestead up`, `dev`, `apply`, `export`) and serve any static SPA with `--public-dir` (Admin Console moves to `/_/` with isolated `hs_admin` and `hs_session` cookies). |
| **Auth, backups, and SDKs** | Isolated superusers and app users, Argon2id passwords, passkeys, OAuth 2.1 PKCE, RFC 8628 device flow, encrypted deduplicated snapshots (Argon2id and XChaCha20-Poly1305), `@myhomestead/sdk` with offline IndexedDB sync, and embeddable `homestead-server` Rust crate. |

---

## Run the 60-second end-to-end demo

Run the automated Expense Approval Agent demo to see MCP field redaction, `200` vs. `202` proposals, `recheck_on_approval`, retry-safe Pull Worker deduplication, and the unified activity trail:

```sh
node examples/expense-approval-agent/demo.mjs
```

See [`examples/expense-approval-agent/`](examples/expense-approval-agent/README.md) for the Blueprint, idempotent worker, and automated regression test.

---

## Documentation

Searchable documentation (plus `llms.txt`, `llms-full.txt`, and raw `.md` mirrors) is live at **[myhomestead.dev/docs](https://myhomestead.dev/docs/)**:

| Guide | What is inside |
| --- | --- |
| [Welcome](docs/index.md) and [Quickstart](docs/quickstart.md) | 5-minute install, `homestead dev`, `serve`, and `up`, first collection, SDK, and MCP setup |
| [Tutorial: Expense approval agent](docs/tutorial.md) | Walkthrough covering Blueprints, MCP redaction, `202` proposals, `recheck_on_approval`, and Pull Workers |
| [How Homestead works](docs/how-it-works.md) | Single-binary SQLite pipeline, request lifecycle, tradeoffs, and workspace crate map |
| [Collections, relations, and files](docs/collections.md) | 10 field kinds and constraints, defaults, immutability, subcollections, links, and blobs |
| [Querying, search, and realtime](docs/querying-and-realtime.md) | CEL filters, cursor pagination, `?expand=`, `:batchGet`, hybrid search, SSE `watch()`, and offline sync |
| [Authentication and tokens](docs/authentication.md) | Isolated superusers and cookies, users, Argon2id, passkeys, OAuth2, OIDC, PKCE, device flow, and attenuation |
| [Permissions and multi-tenancy](docs/permissions.md) | Nested groups and managers, grants, collection and field CEL rules, read redaction, and `homestead explain` |
| [AI agents and MCP](docs/agents.md) | Streamable HTTP `/mcp`, 36 permission-filtered tools, Claude Code plugin, SSE wakeups, and custom prompts |
| [Human-in-the-loop approvals](docs/approvals.md) | Tri-state `200`, `202`, and `403`, revision loops, multi-tenant `policy.approve`, Console, CLI, Slack, and macOS |
| [Guardrails, kill switch, and undo](docs/guardrails.md) | Global `agent_mode` kill switch, per-agent velocity limits, Agent Activity feed, and one-click undo |
| [Hooks, actions, and schedules](docs/automation.md) | Synchronous `before_*`, transactional outbox `after_*`, Custom Actions, zero-worker AI, and cron schedules |
| [Pull Workers and webhooks](docs/workers.md) | Outbound `hbw_` Pull Workers, HMAC-SHA256 webhooks, `invocation_id` deduplication, and dead-letter replay |
| [Brokered AI and OpenAI proxy](docs/ai.md) | Ollama, LM Studio, and cloud tiers (`fast`, `smart`, `vision`), `/v1/ai/openai/v1/*`, `local_only` locks, and quotas |
| [Blueprints and static hosting](docs/blueprints.md) | `homestead.yaml` lifecycle, conflict and security guards, `--public-dir` hosting, and origin isolation |
| [Going to production](docs/production.md) | Caddy, nginx, Cloudflare Tunnel, Tailscale, Docker Compose, `systemd`, SQLite sizing, and security checklist |
| [Backups and recovery](docs/backups.md) | Encrypted deduplicated snapshots, emergency recovery keys, verification, restore, and audit logs |
| [Embedding in Rust](docs/rust-library.md) | `Homestead::builder`, `HomesteadHandle`, in-process Rust hooks and actions, and `McpExtension` |
| [Recipes and cookbook](docs/recipes.md) | Five patterns: multi-tenant SaaS, React approval inbox, receipt OCR, public blog, and nightly AI digest |
| [SDK](docs/reference/sdk.md), [CLI and YAML](docs/reference/cli-and-yaml.md), [CEL, MCP, and REST](docs/reference/api-cel-mcp.md), [FAQ](docs/troubleshooting.md) | Full reference for `@myhomestead/sdk`, CLI flags, `homestead.yaml` v1, 36 MCP tools, REST routes, and troubleshooting |

---

## Repository layout

| Path | Role |
| --- | --- |
| `crates/core` | `homestead-core`: SQLite store, schemas, hybrid search, CEL and Permissions v2, Auth v2, Proposals, guardrails, Blueprints, automation, and encrypted backups |
| `crates/server` | `homestead-server`: embeddable Axum server with AEP REST, OpenAPI 3.1, SSE, MCP, brokered AI, static hosting, and embedded Admin Console |
| `crates/homestead` | `homestead`: single-binary server and CLI |
| `examples/expense-approval-agent` | Runnable flagship demo (Blueprint, setup, MCP reads, proposals, approval recheck, retry-safe Pull Worker, activity trail) |
| `examples/starter-tasks-blueprint` | Single-command full-stack Blueprint (`homestead.yaml` and hosted static UI) |
| `sdk/js` | `@myhomestead/sdk`: zero-dependency JavaScript and TypeScript SDK |
| `web` | React, Vite, and Tailwind v4 source for the embedded Admin Console |
| `website` | Public site and Starlight documentation (`myhomestead.dev`) |
| `desktop-macos` | Experimental SwiftUI macOS menu-bar runner ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `integrations/claude-code` | Claude Code plugin and MCP configuration ([`integrations/claude-code/README.md`](integrations/claude-code/README.md)) |
| `integrations/slack` | Slack Socket Mode approval bot ([`integrations/slack/README.md`](integrations/slack/README.md)) |

---

## Contributing and local checks

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for architecture notes, design invariants, and open [`good first issue`](https://github.com/myhomestead/homestead/labels/good%20first%20issue) tasks.

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build -p homestead-cli --bin homestead && node --test examples/expense-approval-agent/demo.test.mjs
npm --prefix web run typecheck && npm --prefix web run build:console
npm --prefix sdk/js test && make lint-js
npm --prefix website run build
```

## License

MIT. See [`LICENSE`](LICENSE).

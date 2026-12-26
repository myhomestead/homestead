# Homestead

**A backend where AI agents can do useful work under rules you control — with human approval when needed.**

Homestead gives you a complete, single-binary Backend-as-a-Service (BaaS) backed by one SQLite database: dynamic collections with a standard [AEP](https://aep.dev) REST API, live OpenAPI 3.1, real-time SSE change streams, Auth v2 (isolated superusers, built-in `users`, passkeys, external OAuth2/OIDC, RFC 8628 device flow), granular CEL permissions with Proposals & Long-Running Operations, language-agnostic Lifecycle Hooks & Custom Actions (Pull Workers + HTTP), an embedded Data UI Console, an OAuth 2.1 MCP server for AI agents, local-first brokered AI, and encrypted deduplicated backups.

## Key Capabilities

- **Single SQLite vault, AEP REST + live OpenAPI 3.1:** Define dynamic collections at runtime via the Data UI, CLI, REST API, or MCP. Every collection gets standard AEP CRUD, CEL filtering (`filter`), ordering, pagination, `:batchGet`, `?expand=`, links, revisions, soft-delete/undelete, and hybrid FTS5 + semantic search.
- **Agent-native by default (MCP + Proposals + Attenuation):** Connect Claude Code, Cursor, or any MCP client to `/mcp` with Streamable HTTP + SSE resource subscriptions (`homestead://collections/*`, `homestead://records/*`, `homestead://operations/*`). Tri-state CEL policies return `allow`, `deny`, or `require_proposal` (returning HTTP `202` with an AEP-151 Operation until a human approves).
- **Auth v2 & Granular Permissions v2:** Isolated `superusers` table, built-in `users` auth collection, email+password, WebAuthn passkeys, external OAuth2/OIDC providers, RFC 8628 device authorization for CLI/agents, nested `groups`, `grants`, per-field redaction, token attenuation, and `POST /v1/policies:explain`.
- **Language-agnostic Hooks & Custom Actions:** Run `before_*` / `after_*` lifecycle hooks and sync/async typed Custom Actions in any language via outbound Pull Workers (zero public ports needed) or signed HTTP webhooks, backed by a transactional outbox and dead-letter replay.
- **Embeddable Rust Library + TypeScript/JS SDK:** Embed Homestead directly inside a Rust server via `homestead-server`'s `Homestead::builder` / `HomesteadHandle` API, or use `@myhomestead/sdk` (`createClient`, offline sync, SSE `watch()`, Pull Worker runner, and live `homestead typegen`).
- **Standard HTTP & container deployment:** Run `homestead serve` from the single binary or official multi-arch Docker image (`ghcr.io/myhomestead/homestead`), and put it behind any reverse proxy or tunnel (Caddy, nginx, Tailscale, Cloudflare Tunnel) with `--origin https://your-domain`.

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

Prebuilt archives and SHA-256 checksums are also published on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

### 2. Start the server

```sh
homestead serve --open
```

On first run, Homestead prints a one-time setup code and opens the Data UI where you create your initial superuser (or set `HOMESTEAD_SUPERUSER_EMAIL` and `HOMESTEAD_SUPERUSER_PASSWORD` for headless bootstrap). Your SQLite database and blobs live in `~/homestead/data/` by default (override with `--dir`, `--db`, or `HOMESTEAD_DIR`).

*(An experimental SwiftUI macOS menu-bar runner is also available to build from source in [`desktop-macos/`](desktop-macos/README.md).)*

### 3. Install the SDK & connect AI agents

```sh
npm install @myhomestead/sdk
```

```sh
homestead login --hub http://localhost:8787 --email admin@example.com --password '...'
homestead mcp                                  # prints Claude Code / Cursor MCP config
homestead collection create tasks --fields '[{"name":"title","kind":"string","required":true}]'
homestead query tasks --filter 'title != ""'
homestead typegen --out src/homestead.d.ts     # generate live TypeScript definitions
homestead openapi --out openapi.json           # export live OpenAPI 3.1 schema
homestead worker create billing-worker         # create a Pull Worker for hooks & actions
homestead backup                               # create an encrypted deduplicated backup
```

### 4. Try the 60-Second Flagship Demo

See the full permission → proposal → human approval (`recheck_on_approval`) → Pull Worker transient failure & retry → activity trail loop running live against a real `homestead` binary:

```sh
cargo build -p homestead-cli --bin homestead
node examples/expense-approval-agent/demo.mjs
```

See [`examples/expense-approval-agent/`](examples/expense-approval-agent/README.md) for the repeatable setup script, idempotent worker, and automated regression test.

---

## Documentation

| Guide | What's inside |
| --- | --- |
| [Flagship Example](examples/expense-approval-agent/README.md) | Runnable end-to-end demo: repeatable setup, MCP reads, proposals, approval rechecks, retry-safe Pull Worker, and activity trail |
| [Blueprints & Static Hosting](docs/blueprints-and-static-hosting.md) | Declarative `homestead.yaml` Blueprints (`homestead up`, `apply`, `export`, `dev`), conflict safety rules, and `--public-dir` static app hosting |
| [Getting Started](docs/getting-started.md) | Installing, bootstrapping a superuser, CLI login, SDK setup, and deployment behind HTTPS |
| [Architecture](docs/architecture.md) | Single-binary Rust architecture: SQLite store, AEP API, real-time SSE, MCP, and AI broker |
| [Rust Library API](docs/library-api.md) | Embedding Homestead in Rust with `Homestead::builder`, `HomesteadHandle`, local hooks, and local actions |
| [AEP Client SDK & OpenAPI](docs/aep-client-sdk.md) | `createClient()`, OAuth 2.1 PKCE, CEL query builder, `:batchGet`, `?expand=`, SSE `watch()`, and live OpenAPI 3.1 |
| [Auth v2](docs/auth-v2.md) | Isolated `superusers`, `users` collection, passwords, passkeys, external OAuth2/OIDC, and RFC 8628 device flow |
| [Permissions v2](docs/permissions-v2.md) | Nested `groups`, `grants`, collection & field CEL policies, token attenuation, and `policies:explain` |
| [Access & Proposals](docs/access-and-proposals.md) | Tri-state policy decisions, AEP-151 Long-Running Operations (`202 Accepted`), and human-in-the-loop approval |
| [Hooks & Custom Actions](docs/hooks-and-actions.md) | `before_*` / `after_*` lifecycle hooks, Pull Workers, HTTP webhooks, transactional outbox, and typed actions |
| [AI Agents & MCP](docs/agents.md) | Streamable HTTP + SSE MCP server, resource subscriptions, agent detection, and scoped OAuth grants |
| [Brokered AI Service](docs/app-ai-service.md) | Local-first Ollama / LM Studio and optional cloud model routing with privacy locks and quotas |
| [Backups & Recovery](docs/backups.md) | Encrypted deduplicated snapshots, verification, emergency recovery keys, and restore |
| [Troubleshooting & FAQ](docs/troubleshooting.md) | Ports, passkeys, recovery keys, HTTPS reverse proxies, and local AI setup |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | `homestead-core`: SQLite store, dynamic schemas, FTS5 + semantic search, CEL filter & policy engine, Auth v2, Permissions v2, Proposals/LROs, Hooks/Actions/Workers queue, and encrypted backups |
| `crates/server` | `homestead-server`: embeddable Rust server library — AEP REST API, live OpenAPI 3.1, SSE real-time streams, Streamable HTTP MCP server, brokered AI, and embedded Console UI |
| `crates/homestead` | `homestead`: single-binary server & CLI (`serve`, `superuser`, `login`, `collections`, `query`, `search`, `typegen`, `openapi`, `token`, `proposal`, `worker`, `hook`, `action`, `invocation`, `mcp`, `backup`) |
| `examples/expense-approval-agent` | Runnable flagship end-to-end example (repeatable setup, MCP reads, proposals, approval recheck, retry-safe Pull Worker, activity trail) |
| `desktop-macos` | Thin SwiftUI macOS menu-bar runner supervising `homestead serve` with live proposal notifications ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `sdk/js` | `@myhomestead/sdk`: JavaScript/TypeScript AEP client SDK with offline cache, SSE `watch()`, Auth v2, and Pull Worker runner |
| `web` | React + Vite + Tailwind v4 source for the embedded Console UI (`crates/server/console/`) |
| `integrations/claude-code` | Claude Code plugin & MCP configuration for Homestead |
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
HOMESTEAD_LIVE_HUB_TEST=1 swift test --package-path desktop-macos
```

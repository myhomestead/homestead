# Homestead2

**A private personal backend and sandboxed app platform for your household.**

Homestead runs on a computer in your house. It stores your household's records
and files in one private SQLite vault, runs small offline-first web apps in
zero-network sandboxes, shares apps and guest snapshots securely with extended
family through an **end-to-end encrypted relay** (or Cloudflare Tunnel /
Tailscale), and exposes an OAuth 2.1 **MCP server** so Claude, ChatGPT, Gemini,
and Cursor can read, update, and build apps against the exact same household
data — with zero cloud databases, zero silos, and 1-click Undo.

## Why Homestead?

- **One private household vault, not 10 vibe-coded silos:** Instead of spinning
  up a separate database, login, and cloud host for every personal tool,
  Homestead keeps your family's SQLite database and content-addressed files in
  one place you own forever, with automatic daily encrypted, deduplicated
  backups to iCloud Drive, Dropbox, Google Drive, OneDrive, or an external
  drive.
- **App Registry & starter apps:** Install ready-made household apps in one
  click from the built-in registry — starting with **Documents** (private
  document vault with collections, AI classification, and guest share packets),
  **Grocery List**, **Recipes**, **Receipts**, and **People** — or build and
  remix your own with zero-build React + TypeScript compiled directly in Rust.
- **Offline-first Web SDK + zero-network sandboxes:** Bundled web apps run on
  isolated per-app origins with strict CSP, zero outbound network access in
  server handlers, offline-capable caching via the Web SDK and service workers,
  and 1-click Undo for any app's changes.
- **Easy remote access & family sharing:** Keep everything on home Wi-Fi with
  QR pairing, turn on **Tailscale** in 1 click, connect a free **Cloudflare
  Tunnel** on your own domain, or use the **end-to-end encrypted Relay** (where
  TLS terminates on your computer at home) to share apps and scoped guest
  surfaces with extended family safely.
- **OAuth 2.1 MCP + local-first in-app AI (`homestead.ai`):** Connect Claude
  Code, Claude Desktop, Cursor, ChatGPT, or Gemini once over MCP with
  per-collection **Read** / **Write** permissions and sandboxed App Builder
  tools. In-app AI (`homestead.ai`) uses local Ollama / LM Studio by default
  (or an optional cloud API key) while keeping apps 100% network-isolated.

---

## Quick Start

### 1. Run Homestead via the CLI (macOS & Linux — recommended)

Install the single `homestead` binary, then start your Homestead:

```sh
cargo install --path crates/cli
homestead up --open
```

Or install the lean standalone `homebase` AEP backend (no app bundler/JS runtime):

```sh
cargo install --path crates/homebase
homebase serve --open
```

Your browser opens a single-screen setup with starter apps (**Documents**,
**Grocery List**, **Recipes**) and optional sample items pre-selected. Your
apps, agent context (`.mcp.json`, `.homestead/schema.json`, `AGENTS.md`,
skills), and gitignored vault (`data/`) all live cleanly inside `~/homestead/`
(override with `--dir` or `HOMESTEAD_DIR`).

### 2. Or use the macOS menu-bar tray companion

Download **Homestead** (`.dmg`) from **GitHub Releases** (or build from
[`desktop-macos/`](desktop-macos/README.md)). It supervises `homestead serve` in
your menu bar with **Start at login**, **Keep Mac awake while plugged in**, and
a native **Quick Start** window.

### 3. Connect an AI assistant, invite family, or remix an app

```sh
homestead login --hub http://localhost:8787
homestead mcp                         # prints Claude Code / Cursor MCP config
homestead invite Sam                  # prints invite link + terminal QR code
homestead apps install receipts       # install from the App Registry
homestead pull documents && cd documents && homestead dev   # live sandbox preview
homestead deploy                      # install directly onto your Homestead
homestead backup                      # create an encrypted deduplicated backup
```

Read the **[Getting Started Guide](docs/getting-started.md)** and
**[User Guide](docs/guide.md)**.

---

## Documentation

### Using Homestead
| Guide | What's inside |
| --- | --- |
| [Getting Started](docs/getting-started.md) | Installing, first-run setup, connecting phones via QR, and choosing remote access |
| [User Guide](docs/guide.md) | Home screen, Apps & Registry, Data, People & Invites, AI & MCP, Remote Access, and Settings |
| [Remote Access & The Front Door](docs/frontdoor.md) | Home Wi-Fi, E2E Encrypted Relay, Cloudflare Tunnel, and 1-click Tailscale |
| [Backups & Recovery](docs/backups.md) | Encrypted deduplicated backups, verification, recovery keys, and moving to a new computer |
| [Troubleshooting & FAQ](docs/troubleshooting.md) | Home Wi-Fi, passkeys, lost devices, recovery keys, and port/AI issues |

### Building Apps & Connecting Agents
| Guide | What's inside |
| --- | --- |
| [Architecture](docs/architecture.md) | How the hub, SQLite store, FTS5 search, QuickJS runtime, sandboxes, and relay fit together |
| [Ecosystem Architecture](docs/ecosystem-architecture.md) | Four-project blueprint: `homebase` (AEP AI backend), `homestead` (app platform), `homestead-app` (macOS), and `homestead-remote-control` (E2E proxy) |
| [AI Agents & MCP](docs/agents.md) | Household Assistant MCP, per-collection OAuth grants, and sandboxed App Builder tools |
| [Building Apps](docs/apps.md) | App bundles, manifests, dynamic collections, handlers, offline Web SDK, surfaces, and HTTP API reference |
| [Agent Building Guide](docs/building.md) | Concise workflow and patterns for building and previewing apps in sandboxes |
| [App Schemas & SDK](docs/app-schemas-and-sdk.md) | Dynamic collections, additive schema updates, `ext.<app>`, offline Web SDK, and shared UI kit |
| [AEP Client SDK & OpenAPI](docs/aep-client-sdk.md) | Standalone `createClient()`, OAuth 2.1 PKCE, typed CEL queries, `:batchGet`, CORS, and live `x-aep-resource` OpenAPI |
| [App AI Service](docs/app-ai-service.md) | Using `homestead.ai` from apps with local-first privacy locks and budgets |
| [App Registry & Security](docs/app-registry-and-security.md) | Publishing apps, zero-network sandboxing, static install review, and 1-click Undo |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | SQLite store: dynamic collections, FTS5/hybrid search, revisions, CEL filters, encrypted deduplicated backups, static manifest/security review, and `Edition` (`Homebase` / `Homestead`) |
| `crates/homebase-server` | Lean AEP server library (default build has zero `oxc`/`rquickjs`): AEP REST API, live `x-aep-resource` OpenAPI 3.1, `:batchGet`, bearer-only CORS, passkey & OAuth 2.1 auth, `homestead.ai`, E2E Relay client, Cloudflare Tunnel & Tailscale, Data MCP server, and Console UI |
| `crates/homestead-apps` | Homestead private app platform library: enables `homebase-server/apps` (OXC TSX bundler, QuickJS zero-network handlers, preview sandboxes, App Registry, Guest Surfaces, and MCP App Builder tools) |
| `crates/homebase` | `homebase`: standalone single-binary AI-native AEP backend & CLI (`serve`, `collections`, `token`, `typegen`, `openapi`, `mcp`, `backup`) built on lean `homebase-server` |
| `crates/cli` | `homestead`: single-binary Homestead server (`serve`, `up`, `restore`) + developer CLI for React/vanilla scaffolding, sandbox dev loops, deployment, and registry publishing |
| `crates/relay` | `homestead-remote-control` (alias `homestead-relay`): zero-knowledge SNI-splicing relay for end-to-end encrypted remote access |
| `desktop-macos` | Native SwiftUI macOS menu-bar app & Setup Assistant wrapping `homestead serve` ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `examples` | Five starter apps (`documents`, `grocery-list`, `people`, `receipts`, `recipes`) |
| `registry` | GitHub-hosted app registry index and pinned manifests ([`registry/README.md`](registry/README.md)) |
| `sdk/js` | Offline-first JavaScript SDK, service worker helper, shared UI kit (`/_homestead/ui.css`), and dynamic TypeScript definitions (`/_homestead/homestead.d.ts`) |
| `web` | React + Vite source for the Homestead console and shared app runtime (`react.js`, `ui.js`, `icons.js`) |
| `integrations/claude-code` | Claude Code plugin & skills for building on Homestead |

---

### Running checks & tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm --prefix web run typecheck && npm --prefix web run build
npm --prefix sdk/js test && make lint-js
cargo run -p homestead-cli -- registry validate
swift test --package-path desktop-macos
```

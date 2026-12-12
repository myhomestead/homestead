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

### 1. Run Homestead at home (macOS menu-bar app — recommended)

1. Download **Homestead** (`.dmg`) from **GitHub Releases** (or build from
   [`desktop-macos/`](desktop-macos/README.md)).
2. Open **Homestead**. It runs quietly in your menu bar and opens the Setup
   Assistant already signed in on your Mac.
3. Install starter apps from the registry (**Documents**, **Grocery List**,
   **Recipes**, **Receipts**, **People**), scan the QR code on your partner's
   phone, and save your encrypted backup recovery key.

Read the **[Getting Started Guide](docs/getting-started.md)** and
**[User Guide](docs/guide.md)**.

### 2. Or run from source

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

Open the one-time setup link printed in the terminal to finish setup.

### 3. Connect an AI assistant or build an app

Connect Claude Code, Claude Desktop, Cursor, ChatGPT, or Gemini over MCP (see
[docs/agents.md](docs/agents.md)):

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

Or scaffold a zero-build React + TypeScript app backed by your Homestead using
the CLI (or copy your live **Backend Prompt** from **AI & MCP**):

```sh
cargo install --path crates/cli
homestead login --hub http://localhost:8787
homestead new chores --template react && cd chores
homestead dev           # live sandbox preview with sample data
homestead deploy        # installs directly onto your Homestead
```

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
| [AI Agents & MCP](docs/agents.md) | Household Assistant MCP, per-collection OAuth grants, and sandboxed App Builder tools |
| [Building Apps](docs/apps.md) | App bundles, manifests, dynamic collections, handlers, offline Web SDK, surfaces, and HTTP API reference |
| [Agent Building Guide](docs/building.md) | Concise workflow and patterns for building and previewing apps in sandboxes |
| [App Schemas & SDK](docs/app-schemas-and-sdk.md) | Dynamic collections, additive schema updates, `ext.<app>`, offline Web SDK, and shared UI kit |
| [App AI Service](docs/app-ai-service.md) | Using `homestead.ai` from apps with local-first privacy locks and budgets |
| [App Registry & Security](docs/app-registry-and-security.md) | Publishing apps, zero-network sandboxing, static install review, and 1-click Undo |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | SQLite store: dynamic collections, FTS5/hybrid search, revisions, CEL filters, encrypted deduplicated backups, static manifest/security review |
| `crates/hub` | `homestead-hub`: AEP REST API, passkey & OAuth 2.1 auth, QuickJS + OXC TSX app runtime, preview sandboxes, `homestead.ai`, E2E Relay client, Cloudflare Tunnel & Tailscale, MCP server, and React console UI |
| `crates/relay` | `homestead-relay`: zero-knowledge SNI-splicing relay for end-to-end encrypted remote access |
| `crates/cli` | `homestead`: developer CLI for React/vanilla scaffolding, sandbox dev loops, deployment, and registry publishing |
| `desktop-macos` | Native SwiftUI macOS menu-bar app & Setup Assistant wrapping `homestead-hub` ([`desktop-macos/README.md`](desktop-macos/README.md)) |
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

# Homestead

**One private backend on a computer in your house — for your family's everyday apps, files, and AI assistants.**

![How Homestead works](docs/assets/how-homestead-works.svg)

Every time you build a small personal tool—a grocery list, an HSA receipt tracker, a recipe box, a document vault—you usually end up spinning up another cloud database, another login screen, and another data silo that your other tools and AI assistants can’t see.

**Homestead replaces those silos with one local SQLite vault you own.** It runs quietly on a Mac or home server, serves small sandboxed web apps to your family's phones, routes incoming files and notes automatically, and exposes one permissioned **MCP + OAuth** endpoint so Claude, ChatGPT, Gemini, Cursor, and your own apps all work on the exact same household data—with encrypted off-site backups and 1-click Undo.

---

## See the Value in Two Concrete Workflows

### 1. Paperwork Autopilot (`Documents` + `Receipts`)
1. Drop a dentist bill PDF onto your Home Screen Inbox, into a watched folder, or label an email `Homestead` in Gmail.
2. Homestead stores the file once, extracts its text for instant full-text search, classifies it (with local Ollama/LM Studio or an optional API key), and files it in **Documents**.
3. Because **Receipts** is connected to **Documents**, medical and charitable receipts automatically appear in your **HSA & Tax Receipts** ledger—and you can share an expiring read-only packet link with your CPA or ask Claude *"how much HSA-eligible dental spend did we have this year?"*

### 2. Kitchen & Groceries (`Recipes` + `Grocery List`)
1. Paste a recipe or snap a photo of a cookbook page into **Recipes** (or drop it in the Inbox).
2. Scale the recipe (`0.5×`–`3×`) and click **Add to Grocery List**—every ingredient lands on the family's shared **Grocery List** with live sync across phones at the store.
3. Ask your connected AI assistant *"plan three weeknight dinners from our saved recipes and add the missing ingredients to the grocery list"* (with per-collection Read / Direct Write / Propose Only permissions).

---

## Why Homestead?

- **One household vault instead of 10 vibe-coded silos:** SQLite + content-addressed files on your own hardware, with 1-click JSON export and automatic daily encrypted backups (ChaCha20-Poly1305) to iCloud Drive, Dropbox, Google Drive, OneDrive, or an external drive.
- **Apps that actually share data safely:** Apps declare their own collections and run on isolated zero-network origins. They connect through declarative bindings and reactive handlers, with schema evolution and atomic **1-click Undo** on every proposal and inbox action.
- **One permissioned MCP backend for every AI assistant:** Connect Claude Desktop, Claude Code, Cursor, ChatGPT, or Gemini once over OAuth 2.1. Grant persistent per-collection **Read**, **Direct Write** (e.g., `grocery_items`), or **Propose Only** (e.g., `hsa_receipts`, `documents`), plus global full-text search and sandboxed app-building tools.
- **Simple remote access without renting a server:** Stay strictly on home Wi-Fi with QR pairing, connect a free **Cloudflare Tunnel** on your own domain (automatic zone detection + per-app DNS), or use **Tailscale** (Beta).
- **Build custom apps in minutes:** Scaffold a zero-build React + TypeScript + Tailwind app with `homestead new`, or paste your live **Backend Prompt** into Claude Code or Cursor to build and remix apps straight on your Homestead.

---

## How Homestead Compares

| If you’re comparing to… | How Homestead is different |
| --- | --- |
| **Paperless-ngx / Nextcloud / Immich** | Those excel as single-purpose apps. Homestead is a **shared data & app runtime**: Documents, Receipts, Recipes, Grocery List, and custom AI-built apps all share one SQLite vault, live sync, permissions, and one MCP endpoint. |
| **Supabase / PocketBase / Firebase** | Those are general developer backends in the cloud (or per-project instances). Homestead gives your household **one always-on personal backend** with built-in family auth, passkeys, invite QR codes, encrypted backups, and OAuth MCP out of the box. |
| **Notion / Apple Notes / Airtable** | Your data stays on your own machine in plain SQLite + files, works with local AI models, runs real interactive apps, and never locks you into a SaaS subscription. |

---

## What Works Today vs. Roadmap

| Area | Status | Notes |
| --- | --- | --- |
| **macOS Desktop App (Apple Silicon)** | ✅ Ready (build from source or `.dmg` release) | Native SwiftUI menu-bar app wrapping `homestead-hub` (`macOS 14+`) |
| **Headless / Self-Hosted Hub (macOS, Linux, Windows)** | ✅ Ready (from source) | Single Rust binary `homestead-hub` with embedded React console |
| **Starter Apps (`Documents`, `Receipts`, `Recipes`, `Grocery List`, `People`)** | ✅ Ready | Installed in 1 click during setup or from **Apps** |
| **Universal Inbox & Sources (`folder-watcher`, `gmail`, `quick-drop`)** | ✅ Ready | Drag-and-drop Inbox, watched folders, and Gmail label/query sync |
| **OAuth 2.1 MCP + Global FTS5 Search + CLI (`homestead`)** | ✅ Ready | Works with Claude Code, Claude Desktop, Cursor, ChatGPT, Gemini |
| **Home Wi-Fi QR Pairing & Cloudflare Tunnel** | ✅ Ready | Requires `cloudflared` installed for Cloudflare Tunnel |
| **Tailscale Private Mesh** | 🧪 Beta | Console & Home Screen work over Tailscale; isolated per-app subdomains require Home Wi-Fi or Cloudflare Tunnel |
| **Windows / Linux / Intel Mac Desktop Installers** | 🗺️ Roadmap | Run `homestead-hub` from source today |
| **Native iOS / Android Apps** | 🗺️ Roadmap | Phones use responsive web apps today; `homestead-client` Rust/Swift/Kotlin SDK & Universal Links plumbing are in `clients/` |

---

## Quick Start

### Prerequisites (if building from source)
- **Rust** (`stable` toolchain, e.g. via [rustup](https://rustup.rs))
- **Node.js 22+** (only needed if modifying `web/` frontend assets)
- Optional: [`cloudflared`](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/) (`brew install cloudflared`) for free public HTTPS via Cloudflare Tunnel, and [Ollama](https://ollama.com) or [LM Studio](https://lmstudio.ai) for free local AI.

### Option 1: macOS menu-bar app (recommended on Apple Silicon)

Download `Homestead-macOS.dmg` from **GitHub Releases** (once tagged) and drag **Homestead.app** into `/Applications`, or build it locally:

```sh
./desktop-macos/build-app.sh
open desktop-macos/build/Homestead.app
```

Homestead runs quietly in your menu bar and opens the 3-step Setup Assistant already signed in on your Mac:
1. **Name your Homestead** and create your admin profile.
2. **Pick your starter packs** (**Paperwork Autopilot**: `Documents` + `Receipts`, and/or **Kitchen & Groceries**: `Recipes` + `Grocery List`).
3. **Connect your phone** by scanning the QR code on home Wi-Fi (or enable remote access anytime).

### Option 2: Run the hub from source (macOS / Linux / home server)

```sh
cargo run --release -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

Open the one-time setup link printed in the terminal to finish setup in your browser.

### Option 3: Connect your AI assistant or build a custom app

Connect Claude Code (or Claude Desktop, Cursor, ChatGPT, Gemini — see [docs/agents.md](docs/agents.md)):

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

Or scaffold a React + TypeScript app backed by your Homestead with the CLI (or copy your live **Backend Prompt** from **AI & Agents → Personal Backend Kit**):

```sh
cargo install --path crates/cli
homestead login --hub http://localhost:8787
homestead new chores --template react && cd chores
homestead dev           # live sandbox preview with sample data
homestead deploy        # installs (admins) or submits a Proposal (agents)
```

---

## Documentation

### Using Homestead
| Guide | What’s inside |
| --- | --- |
| [Getting Started](docs/getting-started.md) | Installing on macOS or from source, 3-step setup, connecting phones via QR, and remote access |
| [User Guide](docs/guide.md) | Universal Inbox vs. Sources, Data & Mesh, AI & Agents, People & Sharing, Proposals, and Backups |
| [Remote Access (Wi-Fi, Cloudflare & Tailscale)](docs/frontdoor.md) | Home Wi-Fi, free Cloudflare Tunnel front door, Tailscale (Beta), and optional self-hosted relay |
| [Backups & Recovery](docs/backups.md) | Encrypted backups, verification, emergency recovery keys, and moving to a new computer |
| [Troubleshooting & FAQ](docs/troubleshooting.md) | Home Wi-Fi, passkeys, lost devices, recovery keys, and AI/port setup |

### Building Apps, Sources & Connecting Agents
| Guide | What’s inside |
| --- | --- |
| [Architecture](docs/architecture.md) | Hub, SQLite store, FTS5 search, Inbox, Sources airlock, QuickJS runtime, and security model |
| [AI Agents & MCP](docs/agents.md) | Household Assistant MCP, tiered per-collection OAuth grants, and sandboxed App Builder tools |
| [App Building Guide (React/TSX & Agents)](docs/building.md) | Concise guide to zero-build React/TSX pages, `@homestead/ui`, `inbox` handlers, and meshing |
| [App Manifests & API Reference](docs/apps.md) | App bundles, manifests, dynamic collections, QuickJS handlers, triggers, and HTTP API |
| [Ingestion Sources & Pipelines](docs/ingestion.md) | One-way airlock source plugins (`folder-watcher`, `gmail`, `quick-drop`) and custom sources |
| [App Schemas & SDK](docs/app-schemas-and-sdk.md) | Dynamic collections, bindings, JS SDK, and shared UI kit |
| [App AI Service](docs/app-ai-service.md) | Using `homestead.ai` from apps with local-first privacy locks and daily budgets |
| [App Registry & Security](docs/app-registry-and-security.md) | Publishing apps, zero-network sandboxing, and 1-click Undo |
| [Native Apps](docs/native-apps.md) & [Native Client Library](docs/native-library.md) | Building future iOS/Android/desktop apps with `homestead-client` (Swift & Kotlin UniFFI bindings) |
| [The Steward](docs/steward.md) | Automated install safety reviews and duplicate-merge proposals |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | SQLite store: dynamic collections, FTS5 global search, lazy bidirectional schema lenses, unified Proposals, Inbox queue, revisions, CEL filters, bindings |
| `crates/hub` | `homestead-hub`: AEP REST API, passkey & OAuth 2.1 auth, QuickJS + OXC TSX app runtime, Universal Inbox, Source pipelines, `homestead.ai`, Cloudflare Tunnel & Tailscale, MCP, and embedded React console |
| `desktop-macos` | Native SwiftUI macOS menu-bar app wrapping `homestead-hub` ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `crates/cli` | `homestead`: developer CLI for React/vanilla scaffolding, sandbox dev loops, deployment, and registry publishing |
| `crates/relay` | Optional advanced CLI `homestead-relay` binary for self-hosted E2E TLS relays |
| `examples` | Starter apps (`documents`, `receipts`, `recipes`, `grocery-list`, `people`, plus legacy `receipt-tagger`) |
| `sources` | Built-in one-way ingestion source plugins (`folder-watcher`, `gmail`, `quick-drop`) |
| `registry` | Community app registry index and verified manifests ([`registry/README.md`](registry/README.md)) |
| `sdk/js` | JavaScript SDK (`/_homestead/sdk.js`), shared UI kit (`/_homestead/ui.css`), and dynamic TypeScript definitions (`/_homestead/homestead.d.ts`) |
| `web` | React + Tailwind + shadcn/ui source for the embedded console and shared app UI runtime |
| `clients/` | Native client library (`homestead-client`) with Swift and Kotlin UniFFI bindings |
| `integrations/claude-code` | Claude Code plugin & skills for building on Homestead |

---

## Development & Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm --prefix web run typecheck && npm --prefix web run build
npm --prefix sdk/js test && make lint-js
cargo run -p homestead-cli -- registry validate
```

Licensed under the [MIT License](LICENSE).

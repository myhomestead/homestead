# Homestead2

**Home Assistant for your family's data — and the private personal backend for your apps and AI agents.**

Homestead runs on a computer in your house. It keeps your household's records
and files in one private SQLite vault, runs small meshed personal apps on your
family's phones, routes incoming PDFs/photos/notes through a **Universal
Household Inbox**, and exposes a persistent, permissioned **MCP + OAuth
backend** so Claude, ChatGPT, Gemini, Cursor, and your own vibe-coded or native
apps all share the exact same household data — with zero cloud databases, zero
silos, and 1-click Undo.

## Why Homestead?

- **One private household vault, not 10 vibe-coded silos:** Instead of spinning
  up a separate Supabase DB, login, and cloud host for every personal tool,
  Homestead holds your family's SQLite database + content-addressed files in
  one place you own forever, with automatic daily encrypted backups to iCloud
  Drive, Dropbox, Google Drive, OneDrive, or an external drive.
- **Composable apps & safe schema evolution:** Apps declare their own dynamic
  collections, run on zero-network isolated origins, and mesh automatically via
  declarative bindings, reactive Bridges (`Documents → Receipts`, `Recipes ↔
  Grocery List`), and O(1) **lazy bidirectional schema lenses** with atomic
  1-click Undo.
- **Household Assistant MCP + Global FTS5 Search:** Connect Claude Desktop,
  Claude Code, ChatGPT, Gemini, or Cursor once over OAuth 2.1 MCP. Grant
  persistent per-collection **Read**, **Direct Write** (for daily lists like
  `grocery_items`), or **Propose Only** (for sensitive records like
  `hsa_receipts` and `documents`) — plus full-text `search_records`,
  `get_record`, `read_blob`, and sandboxed App Builder tools.
- **Universal Household Inbox & Local Watched Folder:** Drop any PDF bill,
  receipt photo, recipe link, or quick note on the Home Screen, into a local
  watched folder (e.g. `~/Documents/Homestead Inbox`), or from an iOS Share
  Sheet shortcut. Local-first `homestead.ai` routes it to the right app
  automatically (with 1-click Undo), and downstream Bridges fire automatically.
- **Simple Remote Access (Wi-Fi, Tailscale, or Free Cloudflare Tunnel):** Stay
  100% on home Wi-Fi with QR pairing, enable **Tailscale** in 1 click for
  private mesh access, or connect a free **Cloudflare Tunnel** front door on
  your own domain (with automatic zone detection) for family phones, guest
  invite links, and cloud AI assistants (`claude.ai`, `chatgpt.com`).

---

## Quick Start

### 1. Run Homestead at home (macOS menu-bar app — recommended)

1. Download **Homestead** (`.dmg`) from **GitHub Releases** (or build from
   [`desktop-macos/`](desktop-macos/README.md)).
2. Open **Homestead**. It runs quietly in your menu bar and opens the Setup
   Assistant already signed in on your Mac.
3. Install a meshed starter pack (**Paperwork Autopilot:** `Documents →
   Receipts` and/or **Kitchen:** `Recipes ↔ Grocery List`), scan the QR code on
   your partner's phone, and save your encrypted backup recovery key.

👉 Read the **[Getting Started Guide](docs/getting-started.md)** and
**[User Guide](docs/guide.md)**.

### 2. Or run from source

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

Open the one-time setup link printed in the terminal to finish setup.

### 3. Plug in your AI assistant or build on your personal backend

Connect Claude Code, Claude Desktop, Cursor, ChatGPT, or Gemini over MCP (see
[docs/agents.md](docs/agents.md)):

```sh
claude mcp add --transport http homestead http://localhost:8787/mcp
```

Or scaffold a zero-build React + TypeScript app backed by your Homestead using
the CLI (or copy your live **Backend Prompt** from **AI & Agents → Personal
Backend Kit**):

```sh
cargo install --path crates/cli
homestead login --hub http://localhost:8787
homestead new chores --template react && cd chores
homestead dev           # live sandbox preview with sample data
homestead deploy        # installs (admins) or proposes (agents)
```

---

## Documentation

### Using Homestead
| Guide | What's inside |
| --- | --- |
| [Getting Started](docs/getting-started.md) | Installing, guided setup, connecting phones via QR, and choosing remote access |
| [User Guide](docs/guide.md) | Universal Inbox, Data & Mesh, AI & Agents, People & Sharing, Proposals, and Backups |
| [Remote Access (Tailscale & Cloudflare)](docs/frontdoor.md) | Home Wi-Fi, 1-click Tailscale, free Cloudflare Tunnel front door, and advanced self-hosted relay |
| [Backups & Recovery](docs/backups.md) | Encrypted backups, verification, recovery keys, and moving to a new computer |
| [Troubleshooting & FAQ](docs/troubleshooting.md) | Home Wi-Fi, passkeys, lost devices, recovery keys, and port/AI issues |

### Building Apps & Connecting Agents
| Guide | What's inside |
| --- | --- |
| [Architecture](docs/architecture.md) | How the hub, SQLite store, FTS5 search, Inbox, QuickJS runtime, and clients fit together |
| [AI Agents & MCP](docs/agents.md) | Household Assistant MCP, tiered per-collection OAuth grants, and sandboxed App Builder tools |
| [Building Apps](docs/apps.md) | App bundles, manifests, dynamic collections, `inbox` handlers, triggers, and React/TSX pages |
| [App Schemas & SDK](docs/app-schemas-and-sdk.md) | Dynamic collections, bindings, bidirectional schema lenses, JS SDK, and shared UI kit |
| [App AI Service](docs/app-ai-service.md) | Using `homestead.ai` from apps with local-first privacy locks and budgets |
| [App Registry & Security](docs/app-registry-and-security.md) | Publishing apps, zero-network sandboxing, and 1-click Undo |
| [Native Apps](docs/native-apps.md) & [Native Client Library](docs/native-library.md) | Building iOS/Android/desktop apps with `homestead-client` (Swift & Kotlin UniFFI bindings) |
| [The Steward](docs/steward.md) | How Homestead's caretaker proposes duplicate merges and install reviews safely |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | SQLite store: dynamic collections, FTS5 global search, lazy bidirectional schema lenses, unified Proposals, Inbox queue, revisions, CEL filters, bindings |
| `crates/hub` | `homestead-hub`: AEP REST API, passkey & OAuth 2.1 auth, QuickJS + OXC TSX app runtime, Universal Inbox & Watched Folder, `homestead.ai`, Cloudflare Tunnel & Tailscale, MCP, and React console UI |
| `desktop-macos` | Native SwiftUI macOS menu-bar app & Setup Assistant wrapping `homestead-hub` ([`desktop-macos/README.md`](desktop-macos/README.md)) |
| `crates/cli` | `homestead`: developer CLI for React/vanilla scaffolding, sandbox dev loops, deployment, and registry publishing |
| `crates/relay` | Optional advanced CLI `homestead-relay` binary for self-hosted E2E TLS relays |
| `examples` | Meshed starter apps with Inbox handlers (`documents`, `receipts`, `recipes`, `grocery-list`, `people`, `receipt-tagger`) |
| `registry` | Community app registry index and verified manifests ([`registry/README.md`](registry/README.md)) |
| `sdk/js` | JavaScript SDK, shared UI kit (`/_homestead/ui.css`), and dynamic TypeScript definitions (`/_homestead/homestead.d.ts`) |
| `clients/` | Native client library (`homestead-client`) with Swift and Kotlin UniFFI bindings |
| `integrations/claude-code` | Claude Code plugin & skills for building on Homestead |

---

### Running checks & tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
npm --prefix web run typecheck && npm --prefix web run build
cargo run -p homestead-cli -- registry validate
```

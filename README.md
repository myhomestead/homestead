# Homestead2

**Your family's apps and data, kept at home.**

Homestead runs on a computer in your house. It keeps your household's data in
one private place, runs small personal apps (installed from the registry or
built with an AI assistant), and lets the people you choose use them from their
phones. Relatives can open a shared page from an invite link without installing
anything, whenever you choose to open the front door.

## Why Homestead?

- **Yours, at home:** One SQLite database and files folder on your own computer,
  with automatic daily encrypted backups to iCloud Drive, Dropbox, Google
  Drive, OneDrive, or an external drive.
- **Built for non-technical families:** A 4-step guided setup wizard, one-tap
  QR phone sign-in on home Wi-Fi, automatic Wi-Fi discovery (`_homestead._tcp`),
  passkeys, and 1-click Undo on every app change.
- **Personal apps, not bloated SaaS:** Apps declare their own data collections
  dynamically and can be meshed together safely. Start with ready-made apps
  (**Grocery List**, **Receipts**, **Receipt Tagger**, **Documents**) or
  describe what you want in **App Studio**.
- **Privacy-first AI:** Use local models (Ollama / LM Studio auto-detected),
  sign in with ChatGPT (no API key needed), or bring your own OpenAI / Claude /
  Gemini keys—with per-app permissions, quotas, and a **Local only** privacy
  lock.
- **Optional remote access:** Stay 100% on home Wi-Fi, turn on Tailscale in
  one click, or open an end-to-end encrypted **front door** so family and
  guests can connect from anywhere.

---

## Quick Start

### For families — Desktop app (recommended)

1. Download the native installer for **macOS** (`.dmg`), **Windows**
   (`.msi`/`.exe`), or **Linux** (`.AppImage`/`.deb`) from **GitHub Releases**
   (or build from [`desktop/`](desktop/README.md)).
2. Open **Homestead**. It runs in your tray and opens a guided setup wizard
   already signed in on your computer.
3. Follow the 4 steps to name your Homestead, pick starter apps, scan a QR code
   on your phone, and save your encrypted backup & emergency recovery key.

👉 Read the full **[Getting Started Guide](docs/getting-started.md)** and
**[User Guide](docs/guide.md)**.

### For self-hosters — Run from source

```sh
cargo run -p homestead-hub -- --db homestead.db --listen 0.0.0.0:8787
```

Open the one-time setup link printed in the terminal to run the guided setup
wizard. (Use `--listen 127.0.0.1:8787` to keep it strictly on localhost.)

### For app builders & AI agents

Build apps visually in **App Studio**, connect an AI assistant over MCP (see
[docs/agents.md](docs/agents.md)), or use the CLI:

```sh
cargo install --path crates/cli           # puts `homestead` on your PATH
homestead login --hub http://localhost:8787
homestead new chores && cd chores         # starter page, handler, schema, and manifest
homestead dev                             # runs in a sandbox, reinstalling on save
homestead run hello                       # runs a handler there
homestead deploy                          # installs (admins) or proposes (agents)
```

Using **Claude Code**? Install the built-in plugin:

```text
/plugin marketplace add rambleraptor/homestead2
/plugin install homestead@homestead
```

---

## Documentation

### Using Homestead
| Guide | What's inside |
| --- | --- |
| [Getting Started](docs/getting-started.md) | Installing, the 4-step setup wizard, connecting phones, and choosing remote access |
| [User Guide](docs/guide.md) | Apps, App Studio, AI models, people & roles, invites, proposals, and backups |
| [Troubleshooting & FAQ](docs/troubleshooting.md) | Home Wi-Fi, passkeys & HTTPS, lost devices, recovery keys, and port/AI issues |
| [Backups & Recovery](docs/backups.md) | Encrypted backups, verification, recovery keys, and moving to a new computer |
| [The Front Door](docs/frontdoor.md) | Home Wi-Fi HTTPS, Tailscale, Cloudflare Tunnel, and self-hosted E2E relay |

### Building Apps & Extending Homestead
| Guide | What's inside |
| --- | --- |
| [Architecture](docs/architecture.md) | How the hub, core store, runtime, front door, and clients fit together |
| [Building Apps](docs/apps.md) | App bundles, manifests, dynamic collections, pages, handlers, and triggers |
| [App Schemas & SDK](docs/app-schemas-and-sdk.md) | Dynamic collections, schema evolution, bindings, JS SDK, and shared UI kit |
| [AI Agents & MCP](docs/agents.md) | Connecting Claude, ChatGPT, Gemini, Codex, or Cursor over MCP |
| [App AI Service](docs/app-ai-service.md) | Using `homestead.ai` from apps with capability tiers, quotas, and privacy locks |
| [App Registry & Security](docs/app-registry-and-security.md) | Publishing apps, permissions, sandboxing, and 1-click Undo |
| [Native Apps](docs/native-apps.md) & [Native Client Library](docs/native-library.md) | Building iOS/Android/desktop apps with `homestead-client` (Swift & Kotlin bindings) |
| [The Steward](docs/steward.md) | How Homestead's caretaker proposes schema merges safely |

---

## Repository Layout

| Path | What it is |
| --- | --- |
| `crates/core` | SQLite data store: dynamic app-defined collections, revisions, soft delete, CEL filters, bindings |
| `crates/hub` | `homestead-hub`: AEP REST API, passkey & invite auth, QuickJS app runtime, AI service, sharing, sandboxes, proposals, MCP, and console UI at `/` |
| `desktop` | Tauri desktop app: runs the hub with a tray icon, sleep inhibition, mDNS Wi-Fi discovery, and opens the console ([`desktop/README.md`](desktop/README.md)) |
| `crates/relay` | `homestead-relay`: zero-knowledge TLS relay ("front door") for reaching your Homestead from anywhere |
| `crates/cli` | `homestead`: developer CLI for scaffolding, sandbox dev loops, deployment, and registry publishing |
| `examples` | Working starter apps (`grocery-list`, `receipts`, `receipt-tagger`, `documents`) |
| `registry` | Community app registry index and manifests ([`registry/README.md`](registry/README.md)) |
| `sdk/js` | JavaScript SDK, shared UI kit (`/_homestead/ui.css`), and TypeScript definitions |
| `clients/` | Native client library (`homestead-client`) with Swift and Kotlin UniFFI bindings |
| `integrations/claude-code` | Claude Code plugin & skills for building Homestead apps |

---

## API & Development

Homestead's HTTP API follows the [AEP](https://aep.dev) standard. Built-in
platform resources are `people` and `blobs`; apps register their own
collections dynamically in `manifest.json`. Errors use RFC 9457 problem
details.

<details>
<summary>Quick API walkthrough (curl)</summary>

```sh
TOKEN=$(curl -s -X POST localhost:8787/v1/homestead:setup \
  -H 'content-type: application/json' \
  -d '{"setup_code":"<code>","homestead_name":"Ellis Homestead",
       "admin_id":"alex","display_name":"Alex"}' | jq -r .token)

# Install a starter app (registers its own collections, e.g. grocery_items)
curl -X POST localhost:8787/v1/apps:installExample \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"id":"grocery-list"}'

# Create, filter, inspect history, soft-delete, and restore a record
curl -X POST 'localhost:8787/v1/grocery_items?id=milk' \
  -H "authorization: Bearer $TOKEN" \
  -H 'content-type: application/json' \
  -d '{"item":"Milk","aisle":"Dairy","checked":false}'

curl -G localhost:8787/v1/grocery_items -H "authorization: Bearer $TOKEN" \
  --data-urlencode 'filter=aisle == "Dairy"'

curl localhost:8787/v1/grocery_items/milk/revisions -H "authorization: Bearer $TOKEN"
curl -X DELETE localhost:8787/v1/grocery_items/milk -H "authorization: Bearer $TOKEN"
curl -X POST localhost:8787/v1/grocery_items/milk:undelete -H "authorization: Bearer $TOKEN"
```

</details>

<details>
<summary>Core API routes</summary>

| Area | Routes |
| --- | --- |
| Records | `GET/POST /v1/{collection}`, `GET/PATCH/DELETE /v1/{collection}/{id}`, `:undelete`, `/revisions`, `GET /v1/types` |
| Setup & Auth | `GET /v1/homestead`, `POST /v1/homestead:setup`, passkeys (`:startPasskeyRegistration` / `:finishPasskeyRegistration`, `:startPasskeySignIn` / `:finishPasskeySignIn`), `/v1/sessions/current`, `:signOut` |
| People & Invites | `/v1/people`, `/v1/invites`, `POST /v1/invites/{id}:claim`, `/v1/people/{id}/devices`, `/v1/people/{id}/passkeys`, `:revokeAllAccess` |
| Apps & Files | `/v1/apps`, `POST /v1/apps/{id}:issueToken`, `POST /v1/blobs?owner=`, `GET/DELETE /v1/blobs/{id}`, `GET /v1/blobs/{id}:download` |

</details>

### Running tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

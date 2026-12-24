# Getting Started with Homestead

Homestead is a single-binary SQLite Backend-as-a-Service built for **both** web/mobile apps and AI agents. Define a collection once and get an [AEP](https://aep.dev) REST API, live OpenAPI 3.1, typed JavaScript/TypeScript SDK, real-time SSE streams, Auth v2, CEL permissions, Pull Workers, and an OAuth 2.1 MCP server out of the box.

## 1. Install and Run

### Single-binary CLI (macOS, Linux, Windows)

Choose your preferred package manager or installer:

```sh
# Homebrew (macOS & Linux)
brew install myhomestead/tap/homestead

# Shell installer (macOS & Linux)
curl -fsSL https://myhomestead.dev/install.sh | sh

# Scoop (Windows)
scoop bucket add myhomestead https://github.com/myhomestead/scoop-bucket
scoop install homestead

# PowerShell installer (Windows)
irm https://myhomestead.dev/install.ps1 | iex

# Cargo (prebuilt via cargo-binstall, or build from crates.io)
cargo binstall homestead-cli
cargo install homestead-cli

# Nix
nix run github:myhomestead/homestead -- serve --open
```

Or download a prebuilt archive with SHA-256 checksums from [GitHub Releases](https://github.com/myhomestead/homestead/releases), then start the server:

```sh
homestead serve --open
```

By default, Homestead stores its SQLite database and blobs under `~/homestead/data/homestead.db` and serves on `http://localhost:8787`:

- **Data UI (Console):** `http://localhost:8787/`
- **AEP REST API:** `http://localhost:8787/v1/`
- **Live OpenAPI 3.1:** `http://localhost:8787/v1/openapi.json`
- **MCP Server:** `http://localhost:8787/mcp`

Override paths and ports with `--dir`, `--db`, `--listen`, `--origin`, `--port`, or `HOMESTEAD_DIR`.

### Docker (multi-arch `linux/amd64` & `linux/arm64`)

```sh
docker run -p 8787:8787 \
  -v homestead-data:/data \
  -e HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
  -e HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
  ghcr.io/myhomestead/homestead:latest
```

### Headless / CI Bootstrap

Set environment variables before starting `homestead serve` to idempotently create or update an initial superuser:

```sh
HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
homestead serve
```

Or manage superusers directly via CLI:

```sh
homestead superuser create --email admin@example.com --password 'change-me-now' --name "Alex"
homestead superuser list
```

### Building from Source (including experimental macOS menu-bar runner)

```sh
cargo install --path crates/homestead
```

An experimental SwiftUI macOS menu-bar runner can also be built from source in [`desktop-macos/`](../desktop-macos/README.md).

## 2. Log In & Create Your First Collection

```sh
homestead login --hub http://localhost:8787 --email admin@example.com --password 'change-me-now'

homestead collection create tasks \
  --description "Project tasks" \
  --fields '[{"name":"title","kind":"string","required":true},{"name":"done","kind":"bool"}]'

homestead query tasks --limit 20
homestead typegen --out src/homestead.d.ts
```

Creating `tasks` immediately exposes standard AEP REST endpoints (`/v1/tasks`), live OpenAPI 3.1, real-time SSE updates, and permission-checked MCP tools—all governed by the same Permissions v2 policy engine.

## 3. Connect Your App or Your AI Agent

Homestead serves both surfaces from the same SQLite database and policy kernel. Start with whichever fits your workflow—or wire up both.

### Path A: Connect a Web or Mobile App (`@myhomestead/sdk`)

```sh
npm install @myhomestead/sdk
```

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

const task = await hs.collection("tasks").create({ title: "Ship Homestead", done: false });
const stop = hs.collection("tasks").watch((ev) => console.log(ev.op, ev.record));
```

See [AEP Client SDK & OpenAPI](aep-client-sdk.md) for OAuth 2.1 PKCE browser sign-in, CEL queries, `?expand=`, `:batchGet`, offline IndexedDB sync, and Pull Workers.

### Path B: Connect an AI Agent over MCP

```sh
homestead mcp
# Claude Code (Streamable HTTP MCP):
claude mcp add --transport http homestead http://localhost:8787/mcp
```

Using **Claude Code**? You can also install the official Homestead plugin (MCP config + hooks/actions/AI skill):

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

Or mint a scoped CLI/agent token via RFC 8628 device authorization:

```sh
homestead login --hub http://localhost:8787 --device --scopes "tasks:read,tasks:propose"
```

See [AI Agents & MCP](agents.md) for the full MCP tool catalog, tri-state CEL guardrails, token attenuation, and zero-polling SSE proposal wakeups.

> **Building with a coding agent?** Point Claude Code, Cursor, or Codex at [`https://myhomestead.dev/llms.txt`](https://myhomestead.dev/llms.txt) (or [`/llms-full.txt`](https://myhomestead.dev/llms-full.txt)) for a concise, machine-readable index of Homestead's APIs, CLI, CEL grammar, and MCP tools.

## 4. Run the 60-Second Flagship Walkthrough

See both sides working together—dynamic collections, scoped MCP reads with field redaction, routine (`200 OK`) vs. proposal-gated (`202 Accepted`) agent writes, human approval with `recheck_on_approval`, a retry-safe Pull Worker, and a unified activity trail:

```sh
cargo build -p homestead-cli --bin homestead
node examples/expense-approval-agent/demo.mjs
```

Read the full walkthrough in [`examples/expense-approval-agent/README.md`](../examples/expense-approval-agent/README.md).

## 5. Backups & Deployment

- **Encrypted backups:** Open **Settings → Backups** in the Data UI (or run `homestead backup`), create an emergency recovery key, and choose a backup destination folder. See [Backups & Recovery](backups.md).
- **HTTPS / remote access:** Homestead serves standard HTTP on `--listen` (default `127.0.0.1:8787`). Put it behind your preferred reverse proxy or tunnel (Caddy, nginx, Tailscale, Cloudflare Tunnel) and pass `--origin https://your-domain` so passkeys, cookies, and OAuth metadata advertise your public HTTPS URL.

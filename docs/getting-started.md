# Getting Started with Homestead

This guide walks you through installing Homestead, bootstrapping your first superuser, creating a collection, running the flagship agent demo, connecting an SDK or AI agent, and setting up encrypted backups.

## 1. Install and Run

### Single-binary CLI (macOS & Linux)

```sh
cargo install --path crates/homestead
homestead serve --open
```

By default, Homestead stores its SQLite database and blobs under `~/homestead/data/homestead.db` and serves on `http://localhost:8787`:

- **Data UI (Console):** `http://localhost:8787/`
- **AEP REST API:** `http://localhost:8787/v1/`
- **Live OpenAPI 3.1:** `http://localhost:8787/v1/openapi.json`
- **MCP Server:** `http://localhost:8787/mcp`

Override paths and ports with `--dir`, `--db`, `--listen`, `--origin`, `--port`, or `HOMESTEAD_DIR`.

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

### macOS Menu-Bar Runner

Download **Homestead** (`.dmg`) from GitHub Releases or build from [`desktop-macos/`](../desktop-macos/README.md). On first launch it opens a native Quick Start window to create your superuser (or restore a `.hsbackup`), then stays in your menu bar with 1-click **Open Data UI**, **Copy API URL**, **Copy MCP URL**, **Back Up Now**, **Start at login**, and **Keep Mac awake**.

## 2. Log In & Create Your First Collection

```sh
homestead login --hub http://localhost:8787 --email admin@example.com --password 'change-me-now'

homestead collection create tasks \
  --description "Project tasks" \
  --fields '[{"name":"title","kind":"string","required":true},{"name":"done","kind":"bool"}]'

homestead query tasks --limit 20
homestead typegen --out src/homestead.d.ts
```

Or create scoped agent/CLI tokens via the RFC 8628 device flow:

```sh
homestead login --hub http://localhost:8787 --device --scopes "tasks:read,tasks:propose"
```

## 3. Connect the JavaScript/TypeScript SDK

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

const task = await hs.collection("tasks").create({ title: "Ship Homestead", done: false });
const stop = hs.collection("tasks").watch((ev) => console.log(ev.op, ev.record));
```

See [AEP Client SDK & OpenAPI](aep-client-sdk.md) for OAuth 2.1 PKCE, CEL queries, `?expand=`, `:batchGet`, offline sync, and Pull Workers.

## 4. Connect an AI Agent over MCP

```sh
homestead mcp
# Claude Code:
claude mcp add --transport http homestead http://localhost:8787/mcp
```

See [AI Agents & MCP](agents.md) for scoped grants, Proposals/LRO approval, and real-time MCP SSE subscriptions.

## 5. Run the Flagship Agent Workflow Demo

Try a complete, repeatable setup showing MCP reads with field redaction, routine vs. proposal-gated agent writes, human approval with `recheck_on_approval`, a retry-safe Pull Worker, and an activity trail:

```sh
cargo build -p homestead --bin homestead
node examples/expense-approval-agent/demo.mjs
```

See [`examples/expense-approval-agent/README.md`](../examples/expense-approval-agent/README.md).

## 6. Backups & Deployment

- **Encrypted backups:** Open **Settings → Backups** in the Data UI (or run `homestead backup`), create an emergency recovery key, and choose a backup destination folder. See [Backups & Recovery](backups.md).
- **HTTPS / remote access:** Homestead serves standard HTTP on `--listen` (default `127.0.0.1:8787`). Put it behind your preferred reverse proxy or tunnel (Caddy, nginx, Tailscale, Cloudflare Tunnel) and pass `--origin https://your-domain` so passkeys, cookies, and OAuth metadata advertise your public HTTPS URL.

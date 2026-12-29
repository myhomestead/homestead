# Getting Started with Homestead

Homestead is an open-source, self-hosted Backend-as-a-Service (BaaS) in a single Rust binary backed by one SQLite database. Define your collections and rules once to get an [AEP](https://aep.dev) REST API, live OpenAPI 3.1, typed JavaScript/TypeScript SDK, real-time SSE streams, authentication, tri-state CEL permissions with human approvals, scheduled & AI-powered automation, static frontend hosting, and a native OAuth 2.1 MCP server for AI agents.

---

## 1. Install Homestead

Choose your preferred package manager or installer:

```sh
# macOS & Linux (Homebrew)
brew install myhomestead/tap/homestead

# macOS & Linux (shell installer)
curl -fsSL https://myhomestead.dev/install.sh | sh

# Windows (Scoop)
scoop bucket add myhomestead https://github.com/myhomestead/scoop-bucket
scoop install homestead

# Windows (PowerShell installer)
irm https://myhomestead.dev/install.ps1 | iex

# Cargo (prebuilt via cargo-binstall, or compile from crates.io)
cargo binstall homestead-cli
cargo install homestead-cli

# Nix
nix run github:myhomestead/homestead -- serve --open
```

Or run the official multi-arch Docker image (`linux/amd64` & `linux/arm64`):

```sh
docker run -p 8787:8787 \
  -v homestead-data:/data \
  -e HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
  -e HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
  ghcr.io/myhomestead/homestead:latest
```

Prebuilt archives and SHA-256 checksums are also published on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

---

## 2. Start in Seconds

Pick whichever workflow fits what you're doing:

### Option A: Start a blank server (`homestead serve`)

```sh
homestead serve --open
```

On first run, Homestead prints a one-time setup code and opens the Admin Console so you can create your initial superuser. By default, your SQLite database and uploaded files live under `~/homestead/data/homestead.db`, served on `http://localhost:8787`:

- **Admin Console:** `http://localhost:8787/` (moves to `/_/` when hosting a frontend at `/`)
- **AEP REST API:** `http://localhost:8787/v1/`
- **Live OpenAPI 3.1:** `http://localhost:8787/v1/openapi.json`
- **MCP Server:** `http://localhost:8787/mcp`

Override paths and bind addresses with `--dir`, `--db`, `--listen`, `--port`, `--origin`, or `HOMESTEAD_DIR`.

### Option B: Launch a full-stack Blueprint (`homestead up` / `homestead dev`)

If you have a `homestead.yaml` file (or want to try one of the included examples), you can declare collections, CEL approval rules, groups, hooks, schedules, and even a static UI in one file and boot everything in a single command:

```sh
# Run the included Starter Tasks full-stack Blueprint
homestead up examples/starter-tasks-blueprint --open

# Or iterate locally with hot-reload on homestead.yaml + live TypeScript types
homestead dev --open --typegen src/homestead.d.ts
```

See [Blueprints & Static Hosting](blueprints-and-static-hosting.md) for the full `homestead.yaml` guide.

### Headless / CI Bootstrap

Set environment variables before starting `homestead serve` to idempotently create or update your initial superuser without interactive setup:

```sh
HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
homestead serve
```

Or manage superusers directly from the CLI:

```sh
homestead superuser create --email admin@example.com --password 'change-me-now' --name "Alex"
homestead superuser list
```

---

## 3. Create Your First Collection

Log in with the CLI, define a collection, and generate live TypeScript types:

```sh
homestead login --hub http://localhost:8787 --email admin@example.com --password 'change-me-now'

homestead collection create tasks \
  --description "Project tasks" \
  --fields '[{"name":"title","kind":"string","required":true},{"name":"done","kind":"bool","default":false}]'

homestead query tasks --limit 20
homestead typegen --out src/homestead.d.ts
```

Creating `tasks` immediately gives you:
- Standard AEP REST endpoints (`/v1/tasks`) and live OpenAPI 3.1 (`/v1/openapi.json`)
- Real-time Server-Sent Events (`/v1/changes:stream`) and full-text + semantic search (`/v1/search`)
- Permission-checked MCP tools on `/mcp` with an agent-safe default guardrail (`delete.require_proposal = "actor.is_agent"`)

---

## 4. Connect Your App and Your AI Agents

Your web/mobile app and your AI agents share the same SQLite database, schemas, and permission engine.

### Connect a Web or Node App (`@myhomestead/sdk`)

```sh
npm install @myhomestead/sdk
```

```ts
import { createClient } from "@myhomestead/sdk";

// In a Homestead-hosted frontend (--public-dir or Blueprint), `createClient()` works with zero config.
// From external apps or Node.js scripts, pass `url` and `token` (or OAuth 2.1 browser auth):
const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

const task = await hs.collection("tasks").create({ title: "Ship Homestead", done: false });
const stop = hs.collection("tasks").watch((ev) => console.log(ev.op, ev.record));
```

See [API & JavaScript SDK](aep-client-sdk.md) for OAuth 2.1 PKCE browser sign-in, typed CEL queries, `?expand=`, `:batchGet`, offline IndexedDB sync, and Pull Workers.

### Connect an AI Agent over MCP

```sh
# Print ready-to-paste client configs for Claude Code, Cursor, and other MCP clients
homestead mcp

# Or add directly in Claude Code
claude mcp add --transport http homestead http://localhost:8787/mcp
```

Using **Claude Code**? Install the official plugin to add both the `homestead` MCP server and the `homestead-handlers-and-ai` skill:

```text
/plugin marketplace add myhomestead/homestead
/plugin install homestead@homestead
```

For headless CLI scripts or background agents, mint a scoped token via RFC 8628 device authorization:

```sh
homestead login --hub http://localhost:8787 --device --scopes "tasks:read,tasks:propose"
```

See [AI Agents & MCP](agents.md) for the full 36-tool MCP catalog, permission-filtered discovery, tri-state CEL guardrails, token attenuation, and zero-polling SSE proposal wakeups.

> **Building with a coding agent?** Point Claude Code, Cursor, or Codex at [`https://myhomestead.dev/llms.txt`](https://myhomestead.dev/llms.txt) (or [`/llms-full.txt`](https://myhomestead.dev/llms-full.txt)), or run `homestead context` against your live server to dump your project's schemas, policies, and endpoints.

---

## 5. Run the 60-Second Flagship Demo

Watch the entire agentic loop run end-to-end against a real Homestead binary: dynamic collections, MCP reads with field redaction, routine (`200 OK`) vs. proposal-gated (`202 Accepted`) agent writes, human approval with `recheck_on_approval`, a retry-safe Pull Worker, and a unified activity trail:

```sh
node examples/expense-approval-agent/demo.mjs
```

Read the walkthrough in [60s Expense Agent Walkthrough](../examples/expense-approval-agent/README.md).

---

## 6. Next Steps: Approvals, Guardrails, Backups & Deployment

- **Human approvals & safety guardrails:** Review agent proposals in the Console **Review Inbox** (`#/inbox`), request revisions, undo approved changes in one click, or flip the emergency agent kill switch (`homestead guardrails set --mode propose_only`). You can also approve from the terminal (`homestead proposal`), the [Slack approval bot](../integrations/slack/README.md), or the [macOS menu-bar app](../desktop-macos/README.md). See [Access, Proposals & Guardrails](access-and-proposals.md).
- **Automated workflows:** Add cron schedules, zero-worker AI hooks/actions, or language-agnostic Pull Workers in [Hooks, Actions & Schedules](hooks-and-actions.md).
- **Encrypted backups:** Open **Settings → Backups** in the Console (or run `homestead backup`), save your emergency recovery key, and choose a backup folder. See [Backups & Recovery](backups.md).
- **Production HTTPS deployment:** Homestead serves standard HTTP on `--listen` (default `127.0.0.1:8787`). Put it behind Caddy, nginx, Tailscale, or Cloudflare Tunnel and pass `--origin https://your-domain` so passkeys, cookies, and OAuth 2.1 metadata advertise your public HTTPS URL.

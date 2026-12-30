# Quickstart

Go from zero to a running SQLite backend with an Admin Console, typed SDK, and a connected AI agent in **5 minutes**.

---

<!-- steps:start -->
1. ### Install Homestead

   Choose your package manager or container runtime:

   <!-- tabs:start syncKey="install" -->
   #### Homebrew
   ```sh
   brew install myhomestead/tap/homestead
   ```
   #### Shell
   ```sh
   curl -fsSL https://myhomestead.dev/install.sh | sh
   ```
   #### Windows
   ```powershell
   # Scoop
   scoop bucket add myhomestead https://github.com/myhomestead/scoop-bucket
   scoop install homestead

   # Or PowerShell installer
   irm https://myhomestead.dev/install.ps1 | iex
   ```
   #### Docker
   ```sh
   docker run -p 8787:8787 \
     -v homestead-data:/data \
     -e HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
     -e HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
     ghcr.io/myhomestead/homestead:latest
   ```
   #### Cargo / Nix
   ```sh
   # Prebuilt binary via cargo-binstall, or compile from crates.io
   cargo binstall homestead-cli
   cargo install homestead-cli

   # Or run directly with Nix
   nix run github:myhomestead/homestead -- serve --open
   ```
   <!-- tabs:end -->

   Prebuilt binaries and SHA-256 checksums are also published on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

2. ### Start a Server

   Pick either a project-local dev server or a persistent standalone server:

   <!-- tabs:start -->
   #### `homestead dev`
   ```sh
   homestead dev --open --typegen src/homestead.d.ts
   ```
   Creates `./.homestead/data/homestead.db`, bootstraps a local dev superuser (`dev@localhost`), watches `./homestead.yaml` if present, and regenerates `src/homestead.d.ts` on every schema change.

   #### `homestead serve`
   ```sh
   homestead serve --open
   ```
   Stores data in `~/homestead/data/homestead.db`, prints a one-time setup code, and opens the Admin Console at `http://localhost:8787/` to create your first superuser.

   #### Headless / CI
   ```sh
   HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
   HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
   homestead serve
   ```
   Idempotently creates or updates your initial superuser without interactive setup.
   <!-- tabs:end -->

   Your running server exposes four endpoints on `http://localhost:8787`:
   - **Admin Console:** `/` (moves to `/_/` when hosting a frontend at `/`)
   - **AEP REST API:** `/v1/`
   - **Live OpenAPI 3.1:** `/v1/openapi.json`
   - **MCP Server:** `/mcp`

3. ### Create Your First Collection

   Define a `tasks` collection via `homestead.yaml` or the CLI:

   <!-- tabs:start -->
   #### `homestead.yaml`
   Create `homestead.yaml` in your project directory (if `homestead dev` is running, it applies automatically on save):

   ```yaml
   api_version: homestead/v1

   blueprint:
     id: my-app
     name: My App

   collections:
     tasks:
       description: Project tasks
       fields:
         - { name: title, kind: string, required: true }
         - { name: done, kind: bool, default: false }
       policy:
         default_posture: owner_and_grants
         delete:
           require_proposal: "actor.is_agent"
   ```

   #### CLI
   ```sh
   homestead login --hub http://localhost:8787 \
     --email admin@example.com --password 'change-me-now'

   homestead collection create tasks \
     --description "Project tasks" \
     --fields '[{"name":"title","kind":"string","required":true},{"name":"done","kind":"bool","default":false}]'

   homestead typegen --out src/homestead.d.ts
   ```
   <!-- tabs:end -->

   Creating `tasks` immediately gives you REST routes (`/v1/tasks`), live OpenAPI 3.1, real-time SSE (`/v1/changes:stream`), full-text search (`/v1/search`), and permission-checked MCP tools on `/mcp`—with an agent-safe default that routes agent deletes to human approval.

4. ### Connect Your App or an AI Agent

   Your web/mobile apps and AI agents share the exact same database, schemas, and permission engine.

   <!-- tabs:start -->
   #### TypeScript SDK
   Mint a scoped app token via CLI (or copy one from **API Tokens** at `#/tokens` in the Console) and install `@myhomestead/sdk`:

   ```sh
   # Mint a scoped app token and export it as HOMESTEAD_TOKEN
   homestead token create my-app --name "My App" --kind app --scopes "tasks:write"
   export HOMESTEAD_TOKEN="<printed-token>"

   npm install @myhomestead/sdk
   ```

   ```ts
   import { createClient } from "@myhomestead/sdk";
   import type { CollectionRecordMap } from "./homestead.d.ts";

   // Zero-config inside a Homestead-hosted frontend (--public-dir or Blueprint).
   // From external apps or Node.js, pass `url` and `token` (or OAuth 2.1):
   const hs = createClient<CollectionRecordMap>({
     url: "http://localhost:8787",
     token: process.env.HOMESTEAD_TOKEN,
   });

   const task = await hs.collection("tasks").create({
     title: "Ship Homestead",
     done: false,
   });

   const stop = hs.collection("tasks").watch((ev) => {
     console.log(ev.op, ev.record);
   });
   ```

   #### Claude Code / MCP
   ```sh
   # Add Homestead directly to Claude Code
   claude mcp add --transport http homestead http://localhost:8787/mcp

   # Or print ready-to-paste configs for Cursor, Claude Desktop, and others
   homestead mcp
   ```

   Using **Claude Code**? Install the official plugin for both the MCP server and the Homestead handlers/AI skill:
   ```text
   /plugin marketplace add myhomestead/homestead
   /plugin install homestead@homestead
   ```

   #### CLI Device Flow
   ```sh
   # Mint a scoped, time-limited token via RFC 8628 device flow
   homestead login --hub http://localhost:8787 \
     --device --scopes "tasks:propose"
   ```
   <!-- tabs:end -->

5. ### Watch an Agent Hit a Human Approval

   With the policy above, an AI agent can read and create tasks immediately (`200 OK`), while trying to delete a task returns **`202 Accepted`** and stages a reviewable diff in the Console **Review Inbox** (`#/inbox`). Try it from your terminal with an agent token:

   ```sh
   # Mint a scoped agent token (`--kind agent` enforces `actor.is_agent == true`)
   homestead token create demo-agent --kind agent --scopes "tasks:write"

   # Trigger a delete as the agent -> returns HTTP 202 Accepted + Operation
   curl -i -X DELETE http://localhost:8787/v1/tasks/<task-id> \
     -H "Authorization: Bearer <agent-token>"

   # Approve the staged proposal as a human operator
   homestead proposal list --status pending
   homestead proposal approve <proposal-id> --note "Confirmed"
   ```
<!-- steps:end -->

---

## Next Steps

<!-- cards:start -->
- [Tutorial: Expense Approval Agent](tutorial.md) — Run the 60-second flagship demo and walk through every layer in 10 minutes.
- [Blueprints & Static Hosting](blueprints.md) — Serve your frontend directly from Homestead with `--public-dir` and `homestead.yaml`.
- [Permissions & Multi-Tenancy](permissions.md) — Write CEL rules for row-level access, field redaction, and multi-tenant approvals.
- [Going to Production](production.md) — Deploy behind Caddy, nginx, Cloudflare Tunnel, or Tailscale with encrypted backups.
<!-- cards:end -->

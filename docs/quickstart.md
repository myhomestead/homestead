# Quickstart

In 5 minutes, you will install Homestead, create a `tasks` collection, connect a client or AI agent, and approve an agent delete request.

---

<!-- steps:start -->
1. ### Install Homestead

   Run the install command for your platform.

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
   #### Cargo or Nix
   ```sh
   # Prebuilt binary through cargo-binstall, or compile from crates.io
   cargo binstall homestead-cli
   cargo install homestead-cli

   # Or run directly with Nix
   nix run github:myhomestead/homestead -- serve --open
   ```
   <!-- tabs:end -->

   Prebuilt archives and SHA-256 checksums are also on [GitHub Releases](https://github.com/myhomestead/homestead/releases).

2. ### Start a server

   Choose a project-local dev server or a standalone server.

   <!-- tabs:start -->
   #### `homestead dev`
   ```sh
   homestead dev --open --typegen src/homestead.d.ts
   ```
   Homestead creates `./.homestead/data/homestead.db`, creates a local dev superuser (`dev@localhost`), watches `./homestead.yaml`, and writes `src/homestead.d.ts` on every schema change.

   #### `homestead serve`
   ```sh
   homestead serve --open
   ```
   Homestead stores data in `~/homestead/data/homestead.db`, prints a one-time setup code, and opens the Admin Console at `http://localhost:8787/` so you can create your first superuser.

   #### Headless or CI
   ```sh
   HOMESTEAD_SUPERUSER_EMAIL=admin@example.com \
   HOMESTEAD_SUPERUSER_PASSWORD='change-me-now' \
   homestead serve
   ```
   Homestead creates or updates your initial superuser on startup without interactive setup.
   <!-- tabs:end -->

   The terminal prints four local endpoints on `http://localhost:8787`:
   - Admin Console at `/` (moves to `/_/` when hosting a frontend at `/`)
   - AEP REST API at `/v1/`
   - Live OpenAPI 3.1 spec at `/v1/openapi.json`
   - MCP server at `/mcp`

3. ### Create your first collection

   Define a `tasks` collection in `homestead.yaml` or through the CLI.

   <!-- tabs:start -->
   #### `homestead.yaml`
   Save this file as `homestead.yaml` in your project directory. If `homestead dev` is running, Homestead applies it on save.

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

   You now have REST routes at `/v1/tasks`, live OpenAPI 3.1 definitions, SSE events at `/v1/changes:stream`, full-text search at `/v1/search`, and MCP tools at `/mcp`. By default, any agent delete routes to human approval.

4. ### Connect an app or AI agent

   Web apps, mobile apps, and AI agents share the same SQLite database, schemas, and permission engine.

   <!-- tabs:start -->
   #### TypeScript SDK
   Mint a scoped app token with the CLI (or copy one from **API Tokens** at `#/tokens` in the Admin Console), then install `@myhomestead/sdk`.

   ```sh
   homestead token create my-app --name "My App" --kind app --scopes "tasks:write"
   export HOMESTEAD_TOKEN="<printed-token>"

   npm install @myhomestead/sdk
   ```

   ```ts
   import { createClient } from "@myhomestead/sdk";
   import type { CollectionRecordMap } from "./homestead.d.ts";

   // Zero-config inside a Homestead-hosted frontend (--public-dir or Blueprint).
   // From external apps or Node.js, pass url and token (or OAuth 2.1).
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

   #### Claude Code or MCP
   ```sh
   # Add Homestead to Claude Code
   claude mcp add --transport http homestead http://localhost:8787/mcp

   # Or print client configs for Cursor, Claude Desktop, and other MCP clients
   homestead mcp
   ```

   If you use Claude Code, install the official plugin to add both the MCP server and the Homestead skill:

   ```text
   /plugin marketplace add myhomestead/homestead
   /plugin install homestead@homestead
   ```

   #### CLI device flow
   ```sh
   # Mint a scoped, expiring token through RFC 8628 device flow
   homestead login --hub http://localhost:8787 \
     --device --scopes "tasks:propose"
   ```
   <!-- tabs:end -->

5. ### Trigger and approve an agent proposal

   With the `tasks` policy above, an AI agent can read and create tasks (`200 OK`). Deleting a task returns `202 Accepted` and stages a Proposal in **Review Inbox** (`#/inbox`). Run these commands to see the approval flow:

   ```sh
   # Mint a scoped agent token (--kind agent sets actor.is_agent to true)
   homestead token create demo-agent --kind agent --scopes "tasks:write"

   # Delete a task as the agent. Homestead returns HTTP 202 Accepted and an Operation.
   curl -i -X DELETE http://localhost:8787/v1/tasks/<task-id> \
     -H "Authorization: Bearer <agent-token>"

   # Approve the staged proposal as a human operator
   homestead proposal list --status pending
   homestead proposal approve <proposal-id> --note "Confirmed"
   ```

   After approval, Homestead deletes the task and marks the Operation as `done: true`.
<!-- steps:end -->

---

## Next steps

<!-- cards:start -->
- [Tutorial: Expense approval agent](tutorial.md): Run the 60-second flagship demo and trace every layer.
- [Blueprints and static hosting](blueprints.md): Serve your frontend from Homestead with `--public-dir` and `homestead.yaml`.
- [Permissions and multi-tenancy](permissions.md): Write CEL rules for row access, field redaction, and multi-tenant approvals.
- [Going to production](production.md): Deploy behind Caddy, nginx, Cloudflare Tunnel, or Tailscale with encrypted backups.
<!-- cards:end -->

# Task 21: Prune App Studio & Multi-Cloud Bloat + Console IA Overhaul

Status: Done
Depends on: [Task 19](./19-global-search-and-assistant-mcp.md), [Task 20](./20-universal-household-inbox.md)

## Goal
Align the codebase and Console UX sharply with **Identity A (Private Household OS) + Identity B (Personal Data Backend for AI & Apps)** by removing high-maintenance distractions and elevating Homestead's real moats:
1. **Prune high-maintenance / off-strategy subsystems:**
   - Remove `crates/hub/src/harnesses.rs` (local Codex/Gemini subprocess orchestrator) and `StudioView.tsx` (embedded browser IDE); replace with a lightweight **Build / Remix with Your Agent** flow backed by `agent_tasks` + MCP handoff.
   - Remove `crates/hub/src/digitalocean.rs` (DigitalOcean droplet provisioner) and `crates/hub/src/openai_siwc.rs` (fragile consumer ChatGPT OAuth flow) along with their routes and UI.
2. **Streamline Remote Access to 3 crystal-clear modes (`FrontDoorView.tsx` + `cloudflare.rs`):**
   - **At Home Only** (default)
   - **Tailscale** (1-click private mesh)
   - **Cloudflare Tunnel (Front Door)** — free, guided setup with **automatic domain dropdown** (`POST /v1/homestead/front-door:listZones` once the scoped API token is pasted), clear `cloudflared` detection/install guidance, and honest privacy copy.
   - Remove DigitalOcean, shared-relay wizard, and 3-mode LAN-HTTPS clutter from the primary Remote Access UI (keeping `crates/relay` as a CLI/docs option).
3. **Flip the Console Information Architecture:**
   - **Home** (`#/`) — Apps + Universal Inbox drop-zone + `⌘K` Global FTS5 Search.
   - **Data** (`#/data`) — Upgraded **Vault & Mesh** view: visual map of Collections ↔ Apps ↔ Bindings ↔ Bridges ↔ Lenses ↔ Agents, record browsing, and 1-click JSON/CSV export.
   - **Apps** (`#/apps`) — Installed apps, Registry catalog, per-app scopes, `local_only` AI lock, 1-click Undo, and "Request a remix / build with your agent" handoff.
   - **AI & Agents** (`#/ai`) — Promoted out of Settings to a top-level view: connected MCP assistants (with live per-collection permission editor from Task 19), `homestead.ai` local/cloud model config + budgets/audit log, and `agent_tasks` queue.
   - **People & Sharing** (`#/people`) — Family members, devices, QR invites, Guest Surfaces.
   - **Proposals** (`#/proposals`) — Unified approval & undo inbox.
   - **Settings** (`#/settings`) — Slimmed cleanly to Backups, Remote Access, Watched Inbox Folder, and System (breaking up the 113 KB `SettingsView.tsx`).

## Why
Currently, `SettingsView.tsx` (113 KB), `FrontDoorView.tsx` (70 KB), `StudioView.tsx` (50 KB), `harnesses.rs` (84 KB), `openai_siwc.rs` (47 KB), and `digitalocean.rs` (20 KB) make Homestead feel like an embedded Lovable clone + cloud-DevOps panel, while hiding Homestead's actual unfair advantages (`DataExplorerView.tsx` at 5.8 KB and MCP/AI buried inside Settings). Pruning and reorganizing around Data + AI & Agents cuts hundreds of kilobytes of maintenance weight and makes the A + B story unmistakable on sight.

## Architecture & Changes Required

### 1. Rust Hub Pruning & Cloudflare Zone Picker (`crates/hub/src/`)
- Remove `harnesses.rs`, `digitalocean.rs`, and `openai_siwc.rs` from `crates/hub/src/lib.rs` and delete their files; clean up unused routes (`/v1/harnesses*`, `/v1/homestead/ai-settings/chatgpt*`, DigitalOcean branch in `frontdoor_api.rs`).
- Remove unused `ChatGptAuthStore` / `ChatGptProfile` references if no longer used in `crates/hub` (or keep `crates/core/src/ai.rs` backwards-compatible for existing DBs while removing active ChatGPT SIWC provider calls).
- Add `list_zones(hub, token)` in `crates/hub/src/cloudflare.rs` calling `GET /zones?per_page=50&status=active` and expose `POST /v1/homestead/front-door:listZones` in `crates/hub/src/frontdoor_api.rs` so the Cloudflare setup form auto-populates the user's domains after pasting their API token.
- Add `GET /v1/homestead/mesh` (or compose from existing endpoints) returning a clean snapshot for the **Vault & Mesh** view: collections (with record counts & lens version), installed apps (with scopes, bindings, triggers, inbox handlers), active bridges/links counts, and connected agents (with their per-collection scopes).

### 2. Console Navigation & Views (`web/src/console/`)
- Update `ConsoleShell.tsx` and `App.tsx` sidebar navigation to:
  - **Home Screen** (`#/`)
  - **Overview** (`#/admin`)
  - **Data & Mesh** (`#/data`)
  - **Apps** (`#/apps`)
  - **AI & Agents** (`#/ai`)
  - **People & Sharing** (`#/people`)
  - **Proposals** (`#/proposals`)
  - **Remote Access** (`#/front-door`)
  - **Settings** (`#/settings`)
- Delete `StudioView.tsx` (redirect `#/studio` to `#/ai` with a clean handoff card so old links never 404).
- Upgrade `DataExplorerView.tsx` into **Data & Mesh**:
  - **Mesh Overview** tab: interactive card/graph view showing each Household Collection → which Apps read/write/extend it, active Bindings & Schema Lenses (Task 18), Triggers/Bridges, and which AI Agents have Read/Write/Propose access.
  - **Collections & Files** tab: record counts, schema version badge, browse, and **Export JSON / CSV**.
- Create top-level `AiAgentsView.tsx` (`#/ai`):
  - **Connected AI Assistants (MCP):** list connections, toggle per-collection Read / Direct Write / Propose / Blobs / Builder scopes inline (`PATCH /v1/agent-connections/{id}`), 1-click copy MCP URL for Claude / ChatGPT / Cursor / Gemini.
  - **Agent Requests (`agent_tasks`):** queue an app build, remix, or meshing request and copy a ready-made prompt for the user's connected assistant.
  - **In-App AI (`homestead.ai`):** clean Local (Ollama / LM Studio auto-detect) + optional Cloud BYO API key tier mapping (`fast` / `smart` / `vision`), daily quotas, and recent AI access audit log.
- Rewrite `FrontDoorView.tsx` into a crisp ~300-line Remote Access screen:
  - 3 cards: **At Home Only**, **Tailscale (1-click)**, **Cloudflare Tunnel (Free Front Door)**.
  - Cloudflare guided flow: link to create scoped token (`Zone: DNS: Edit` + `Account: Cloudflare Tunnel: Edit`) → paste token → auto-loads domain dropdown via `:listZones` → enter subdomain name → check `cloudflared` status → click **Turn on Front Door**.
- Slim `SettingsView.tsx` to **Backups & Recovery**, **Watched Inbox Folder**, **Homestead Appearance**, and **System / Security Log**.
- Wire `⌘K` Quick Jump in `ConsoleShell.tsx` to query `GET /v1/search` in real time alongside app/page navigation.

## Acceptance Criteria
- [ ] `harnesses.rs`, `digitalocean.rs`, `openai_siwc.rs`, and `StudioView.tsx` are cleanly removed with zero broken references or dead routes.
- [ ] `POST /v1/homestead/front-door:listZones` returns active Cloudflare zones for a valid API token (tested with fake Cloudflare API).
- [ ] Console builds cleanly (`npm run build` in `web/`) with **Data & Mesh**, **AI & Agents**, streamlined **Remote Access**, slimmed **Settings**, and live FTS5 `⌘K` search.
- [ ] `cargo test` and `cargo clippy --all-targets -- -D warnings` pass with zero warnings.

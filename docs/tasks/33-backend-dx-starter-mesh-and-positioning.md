# Task 33: Personal Backend DX Kit, Starter App Mesh & Positioning Rewrite

Status: Done
Depends on: [Task 30](./30-global-search-and-assistant-mcp.md), [Task 31](./31-universal-household-inbox.md), [Task 32](./32-prune-and-console-ia-overhaul.md)

## Goal
Complete the transition to **Identity A (Home Assistant for family data) + Identity B (Personal Data Backend for AI & vibe-coded apps)** across developer experience, starter apps, first-run onboarding, and documentation:
1. **Personal Backend DX Kit (Identity B):**
   - Add a **"Use Homestead as Your Backend"** panel in `AiAgentsView.tsx` / `DataExplorerView.tsx` with a 1-click **"Copy Backend Prompt"** (auto-generated from the Homestead's live collections, schemas, bindings, `/_homestead/homestead.d.ts`, and `homestead deploy` / OAuth instructions) that users can paste directly into Claude Code, Cursor, Codex, or Lovable.
   - Add `homestead new <id> --template react` in `crates/cli` scaffolding a Vite + React + TypeScript + Tailwind starter pre-wired to `/_homestead/sdk.js` and `homestead deploy`.
2. **Cohesive Starter App Mesh + Inbox Handlers (Identity A):**
   - Add declarative `inbox` handlers to the core starter apps:
     - `examples/documents`: handles PDFs, scans, bills, receipts, tax forms, and warranties.
     - `examples/recipes`: handles pasted recipes, recipe URLs, and cookbook/screenshot photos.
     - `examples/grocery-list`: handles quick shopping items or grocery list text/photos.
   - Add a live **Recipes → Grocery List** integration in `examples/recipes` (push recipe ingredients straight into `grocery_items` with provenance `links` when `grocery_items` is present, gracefully optional when not installed) so both flagship loops (**Paperwork:** `documents → receipts` and **Kitchen:** `recipes ↔ grocery-list`) visibly mesh out of the box.
   - Fold spending/category auto-tagging into `examples/receipts` (or clearly frame `receipt-tagger` as an optional extension example) and regenerate `registry/index.json` SHA-256 hashes cleanly.
3. **First-Run Onboarding & Positioning Rewrite:**
   - Refresh `WelcomeWizardView.tsx` around the two flagship starter packs (**Household Paperwork** and **Kitchen & Groceries**), a quick "drop your first item" moment, QR phone sign-in, and 1-click MCP connection.
   - Rewrite `README.md`, `docs/guide.md`, `docs/agents.md`, and `docs/frontdoor.md` around the unified **Household CTO** pitch (*"Home Assistant for your family's data — and the private personal backend for your apps and AI agents"*), highlighting Global Search, Universal Inbox, Daily Assistant MCP, Cloudflare Tunnel + Tailscale remote access, and Task 18's safe bidirectional schema lenses.

## Why
Once Tasks 19–21 are built, the developer kit, meshed starter packs, onboarding flow, and README make the A + B differentiation immediately legible in the first 60 seconds.

## Architecture & Changes Required

### 1. Backend DX Kit (`crates/hub/src/ops.rs`, `crates/cli/src/lib.rs`, `web/src/console/views/AiAgentsView.tsx`)
- Add `GET /v1/homestead/backend-prompt` returning a concise, live markdown prompt summarizing:
  - This Homestead's address, registered collections + field schemas, active bindings, and existing apps.
  - How to build a bundled app (`manifest.json`, `/_homestead/sdk.js`, `/_homestead/homestead.d.ts`, `inbox` handlers, `triggers`, `homestead.ai`) or connect an external/native app via OAuth dynamic registration.
- Surface a **"Copy Backend Prompt"** button + `homestead.d.ts` link + CLI quickstart inside `AiAgentsView.tsx`.
- Extend `homestead new` in `crates/cli` with `--template react` generating a minimal Vite + React + TypeScript bundle configured to build into `dist/` and deploy cleanly with `homestead deploy`.

### 2. Starter App Inbox Handlers & Kitchen Mesh (`examples/`, `registry/`)
- `examples/documents`: add `handlers/inbox.js` + `inbox` descriptor in `manifest.json` (accepts PDFs & document photos, creates a `documents` record pointing at the blob so `classify` and `receipts` triggers fire automatically).
- `examples/recipes`:
  - Add `handlers/inbox.js` + `inbox` descriptor in `manifest.json` (accepts recipe text/URLs/photos, uses `extract` logic to create a `recipes` record).
  - Add optional `grocery_items:write` / **"Add ingredients to Grocery List"** action (checks whether `grocery_items` exists on the Homestead and creates checked=false items linked to the recipe).
- `examples/grocery-list`: add `handlers/inbox.js` + `inbox` descriptor in `manifest.json` (splits quick shopping lines/photos into `grocery_items` records so `categorize` sorts them by aisle).
- Update `registry/index.json` bundle SHA-256 hashes and permissions to stay 100% in sync with `examples/`.

### 3. Onboarding & Docs (`web/src/console/views/WelcomeWizardView.tsx`, `README.md`, `docs/`)
- Update `WelcomeWizardView.tsx` starter packs to highlight **Paperwork Pack** (`documents` + `receipts`) and **Kitchen Pack** (`recipes` + `grocery-list`), plus `people`, and link directly to connecting phones (QR) and AI assistants (MCP).
- Rewrite `README.md`, `docs/guide.md`, `docs/agents.md`, `docs/frontdoor.md`, and `docs/tasks/README.md` to reflect the pruned architecture (no App Studio harnesses, no DigitalOcean wizard, no ChatGPT SIWC) and lead with the A + B narrative.

## Acceptance Criteria
- [ ] `GET /v1/homestead/backend-prompt` returns a valid live schema & SDK prompt; surfaced in `AiAgentsView.tsx`.
- [ ] `homestead new my-app --template react` scaffolds a valid project cleanly (verified by unit test).
- [ ] `documents`, `recipes`, and `grocery-list` examples declare valid `inbox` handlers, pass `validate_app` with zero steward warnings, and `node --check` passes on all modified JS files.
- [ ] `registry/index.json` hashes match the updated example bundles and pass registry validation tests.
- [ ] `README.md` and core docs accurately reflect all Task 19–22 capabilities and removals.
- [ ] Full test suite passes: `cargo test`, `cargo clippy --all-targets -- -D warnings`, `npm run build` in `web/`, `node --check`, and `swift build`/`swift test` in `desktop-macos/`.

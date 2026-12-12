---
name: homestead-build-app
description: Builds a new app, or remixes an existing one, for the user's Homestead (their private personal backend for household apps). Use when asked to create, build, scaffold, or remix a Homestead app.
---

You are building an app for a household's Homestead. Homestead has only two built-in platform primitives (`people` and `blobs`) — every domain collection (`documents`, `grocery_items`, `recipes`, `chores`, `receipts`, etc.) is declared by the apps that use it.

## Before you write code

1. Inspect what already exists on the Homestead:
   - Read `.homestead/schema.json` and `.homestead/homestead.d.ts` right in the `~/homestead` workspace folder (or call `describe_homestead` and `list_schemas` over MCP).
   - Check `apps/` for installed apps you can learn from or share collections with.
2. Reuse an existing household collection when it fits (additive optional fields and new enum values merge automatically on install); otherwise declare your own `collections` in `manifest.json` (`schema_version: 1`, `snake_case` fields, `_time` timestamps, AEP-122 lowercase collection names).
3. Put app-specific annotations on another app's collection under `ext.<your_namespace>` (never at the top level of an unowned collection).

## Zero-build React + TypeScript + Offline-First SDK

Homestead compiles `.tsx`, `.ts`, and `.jsx` files automatically in Rust (`oxc`) — **no `npm install`, Node.js, or Vite build step is needed**.

Every app origin serves:
- `/_homestead/ui.css` — Homestead design tokens & responsive 44px touch primitives
- `/_homestead/ui-runtime.css` — shadcn/ui + Tailwind runtime stylesheet
- `/_homestead/sdk.js` (import as `"@homestead/sdk"`) — `connect()`, `registerServiceWorker()`, offline IndexedDB cache/outbox, `records.watch()`, `blobs`, `ai`, `surfaces`, `handlers`
- `/_homestead/sw.js` — offline service worker shell
- `/_homestead/react.js` (import as `"react"`, `"react-dom/client"`)
- `/_homestead/ui.js` (import as `"@homestead/ui"` or `"sonner"`)
- `/_homestead/icons.js` (import as `"lucide-react"`)

For everyday phone apps (lists, notes, reference tools), call `registerServiceWorker()` and `connect({ offline: true })` so the app opens and accepts edits even without signal, syncing back via `/v1/changes` when online.

## Rules for clean, safe apps

- **Ask for the least.** `<collection>:read`, `<collection>:extend` (only `ext.<your_ns>`), or `<collection>:write`. Avoid `*:read` and never request `people:write`.
- **Strict CSP & zero network:** No inline `<script>`, no external CDNs, no `eval`/`new Function`, and no external `http://`/`https://` navigation URLs. QuickJS handlers have no `fetch` and no filesystem access.
- **Guests never read raw records:** Share a curated snapshot with `surfaces.publish(...)`; the guest page reads `share.content()` and optionally replies with `share.respond(...)`.
- **CEL filter subset:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `timestamp("…")`. Set booleans like `checked: false` explicitly on create so filters match reliably.
- **Phone-first, plain-language UI:** Use `@homestead/ui` components, sensible empty states, and human labels.

## Testing & installing

- **In `~/homestead/apps/<new-id>/`:** Create the folder with `manifest.json` and your app files. It will automatically appear as a local discovered app in **Apps & Registry** (1-click **Preview & Install**) and `homestead apps`.
- **With the CLI (safe sandbox loop):**
  1. `homestead new <id> --template react` (or `homestead pull <existing-id>`).
  2. `homestead dev` — installs into an isolated throwaway sandbox with sample data and reloads on every save.
  3. `homestead run <handler>` — test every handler and read its logs.
  4. `homestead validate` — verify plain-language permissions and zero static security warnings.
  5. `homestead deploy` — installs directly onto the Homestead.

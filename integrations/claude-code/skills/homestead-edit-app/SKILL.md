---
name: homestead-edit-app
description: Edits, customizes, or debugs an installed Homestead app directly on disk inside the user's Homestead workspace folder (~/homestead/apps/<id>/). Use when modifying an installed app's UI, handlers, or manifest.
---

Installed Homestead apps live directly on disk in the user's Homestead workspace folder (default `~/homestead/apps/<id>/`).

## 1. Inspect before editing

1. Read `.homestead/schema.json` and `.homestead/homestead.d.ts` at the workspace root to see every registered collection, field type, and existing app.
2. Read `apps/<id>/manifest.json` to inspect the app's current `version`, `collections`, `permissions`, `handlers`, `surfaces`, and `ai` config.
3. Check the app's existing code (`App.tsx`, `app.css`, `handlers/*.js`) so your changes match its conventions and scopes.

## 2. Live code edits vs manifest changes

- **Code edits are live immediately:** Changes to `.tsx`, `.ts`, `.jsx`, `.js`, `.css`, `.html`, and `handlers/*.js` take effect right away — refresh the browser or trigger the handler again. Homestead compiles `.tsx`/`.ts`/`.jsx` in Rust automatically (zero Node/Vite build step).
- **Pre-compiled CSS reminder:** `/_homestead/ui-runtime.css` does not run Tailwind JIT per app. Prefer `@homestead/ui` components + standard utilities, and put custom rules in the app's own CSS file (linked from `index.html`).
- **Keep metadata files alone:** Leave `AGENTS.md`, `CLAUDE.md`, `tsconfig.json`, and `.homestead/` untouched — they are ignored when serving or bundling the app.
- **Manifest changes require explicit approval:** Edits to `manifest.json` (adding permissions, collections, handlers, surfaces, or AI tiers) are never activated silently so disk edits cannot escalate scopes.
  - Additive schema changes (new optional fields, new enum values, relaxed `required`) merge automatically when synced.
  - After editing `manifest.json`, ask the user to click **Sync from disk** on `#/apps/<id>` — or bump `version` (semver, e.g. `1.0.0` → `1.0.1`) and run `homestead validate apps/<id>` + `homestead deploy apps/<id>`.

## 3. Debugging broken apps & handlers

- **TSX / TypeScript compile errors:** If a page shows a blank screen after an edit, inspect the browser network tab or `curl` the `.tsx` file on the app origin — Homestead returns the exact `oxc` syntax error message when compilation fails.
- **Handler errors & logs:** Check recent runs via `GET /v1/apps/{id}/runs` (or on `#/apps/<id>` under **Recent runs**), or test in a throwaway sandbox with `homestead run <handler>` / MCP `sandbox_run_handler`.
- **Permission errors (`403`):** Verify the scope exists in `manifest.json` **and** has been synced (`:syncFromDisk` / `homestead deploy`). Remember `records.update(record.path, patch)` and `records.delete(record.path)` take the full `record.path`, not `(collection, id)`.
- **Undo mistakes safely:** Every write by an app is recorded in `changes` with `actor = "apps/<id>"`, so an admin can revert bad writes in one click (**Undo changes** on `#/apps/<id>` or `homestead apps undo <id>`).

## 4. Remote or high-risk edits

When editing from a different machine than the hub — or testing risky migrations/handler writes — iterate in a throwaway sandbox first:
- **CLI:** `homestead pull <id> && cd <id> && homestead dev` → verify → `homestead validate` → `homestead deploy` (bump `version` in `manifest.json`).
- **MCP:** `get_app_files` → `create_sandbox` → `sandbox_install` / `sandbox_patch_files` → `sandbox_run_handler` / `sandbox_preview` → `validate_app`.

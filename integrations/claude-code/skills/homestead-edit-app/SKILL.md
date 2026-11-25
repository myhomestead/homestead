---
name: homestead-edit-app
description: Edits, debugs, or upgrades an existing installed Homestead app stored on disk. Use when asked to modify, fix, style, add a feature to, or troubleshoot an app in the Homestead Apps folder.
---

Installed Homestead apps live directly on disk in the user's configured Homestead Apps folder (`<apps_dir>/<app-id>/`), and **code edits are live immediately**.

## How live disk editing works

1. **Instant code updates (no build or deploy step):**
   - Editing `.tsx`, `.ts`, `.jsx`, `.js`, `.css`, `.html`, or `handlers/*.js` inside `<apps_dir>/<app-id>/` takes effect immediately.
   - The hub recompiles modified `.tsx`/`.ts`/`.jsx` files on demand in Rust (`oxc`) keyed by live file content — just refresh the app in the browser or trigger the handler again.
2. **TypeScript intelligence out of the box:**
   - Each app folder includes `.homestead/homestead.d.ts` (generated from this app's live bound collection schemas and SDK types) and `tsconfig.json`.
   - Read `.homestead/homestead.d.ts` and `manifest.json` first so your field names, enum values, and SDK calls match the live schema exactly.
   - Do not put runtime app code inside `.homestead/` or dotfiles; hidden files, `node_modules`, `AGENTS.md`, `CLAUDE.md`, and `tsconfig.json` are excluded from bundles.
3. **Manifest changes require admin approval (`manifest.json`):**
   - Changes to `permissions`, `collections`, `schema_version`, `extensions`, `handlers` registrations, `surfaces`, or `ai` in `manifest.json` are **not** activated silently for security.
   - After editing `manifest.json`:
     - Bump `version` (semver, e.g. `1.0.0` → `1.0.1`).
     - If you changed `collections`, bump `schema_version` (`1` → `2`):
       - **Additive changes** (new optional fields, new enum values, relaxing `required`, new non-colliding collections) apply automatically on sync/upgrade.
       - **Breaking changes** (changing field kind, adding a `required` field, renaming/removing mapped fields) open a `schema_migration` proposal so existing data stays safe.
     - Tell the user to click **Review & sync from disk** on the app's detail page in their Homestead console (or run `homestead validate` + `homestead deploy` / `POST /v1/apps/{id}:syncFromDisk`).

## Editing checklist

1. Read `manifest.json` and `.homestead/homestead.d.ts` first.
2. Respect the app's existing permissions — don't add `:write` if `:extend` or `:read` is enough.
3. Keep strict CSP compliance (no inline scripts, no external CDNs, no `eval`).
4. For risky changes or handler rewrites, test in a sandbox first (`homestead dev` / `homestead run <handler>`, or MCP `create_sandbox` + `sandbox_preview`) before editing or after editing.
5. Check `homestead validate` if `manifest.json` or handlers changed, and let the user know if a manifest sync is needed.
6. Remember: previous installed versions are preserved in Homestead, so the admin can roll back from the console at any time.

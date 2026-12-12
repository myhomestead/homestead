---
name: homestead-edit-app
description: Edits, customizes, or debugs an installed Homestead app directly on disk inside the user's Homestead workspace folder (~/homestead/apps/<id>/). Use when modifying an installed app's UI, handlers, or manifest.
---

Installed Homestead apps live directly on disk in the user's Homestead workspace folder (default `~/homestead/apps/<id>/`).

## Live editing workflow

1. **Inspect the workspace first:**
   - Read `.homestead/schema.json` and `.homestead/homestead.d.ts` for all registered household collections and TypeScript types.
   - Read `apps/<id>/manifest.json` to see the app's current `version`, `collections`, `permissions`, `handlers`, and `surfaces`.
2. **Code edits are live immediately:**
   - Changes to `.tsx`, `.ts`, `.jsx`, `.js`, `.css`, `.html`, and `handlers/*.js` take effect right away — just refresh the browser or trigger the handler again.
   - Homestead compiles `.tsx`/`.ts`/`.jsx` in Rust automatically (zero Node/Vite build needed).
   - Keep `AGENTS.md`, `CLAUDE.md`, `tsconfig.json`, and dotfiles untouched — they are ignored when serving or bundling the app.
3. **Manifest changes require explicit sync:**
   - Edits to `manifest.json` (adding permissions, collections, handlers, surfaces, or AI tiers) are never activated silently so disk edits cannot escalate scopes.
   - Additive schema changes (new optional fields, new enum values, relaxed `required`) merge automatically when synced.
   - After editing `manifest.json`, ask the user to click **Sync from disk** on the app's detail page (`#/apps/<id>`) or run `homestead validate` and `homestead deploy`.
4. **Remote or risky edits:**
   - If working on a separate laptop from the hub or testing risky handler writes, run `homestead pull <id> && cd <id> && homestead dev` to iterate against an isolated sandbox with sample data before `homestead deploy`.
   - Every write by an app is logged in `changes` with `actor = "apps/<id>"`, so an admin can revert mistakes in one click (`homestead apps undo <id>` or **Undo changes** on `#/apps/<id>`).

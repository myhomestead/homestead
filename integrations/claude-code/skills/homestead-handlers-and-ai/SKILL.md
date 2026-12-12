---
name: homestead-handlers-and-ai
description: Writes Homestead QuickJS server handlers (triggers, schedules, from_pages), typed cross-collection links, guest share surfaces, blob inspection, and local-first homestead.ai calls. Use when adding automation, AI features, or guest sharing to an app.
---

Homestead app handlers run in a fresh **QuickJS** sandbox with zero filesystem access and zero outbound network access (`fetch` does not exist).

## Handler entry point

Export or define `run(event)` (sync or `async`):

```js
async function run(event) {
  homestead.log("event:", event.type);
  return { ok: true };
}
```

- `schedule` — five-field cron in the hub's local time.
- `triggers` — `record.create`, `record.update`, `record.delete` (`event.path`, `event.record`, `event.actor`). Apps never see their own writes, and chained triggers stop at depth 4.
- `from_pages: true` — invoked from app pages via `hs.handlers.run(id, input)` (`event.input`, `event.person`).

## Host APIs inside `homestead`

- `homestead.records.{list, get, create, update, delete}`
- `homestead.links.{create, list, delete}` — typed relationships between records (e.g. `recipes/rc1` → `grocery_items/gr1`).
- `homestead.blobs.{get, readText}` — file metadata and UTF-8 text (up to 5 MB). From pages, `hs.blobs.inspect(path)` extracts safe PDF/text metadata and preview text.
- `homestead.surfaces.{publish, get}` — publish read-only guest snapshots (`data` up to 256 KB + explicit `files` blob paths) so extended family can view and respond without ever reading raw household tables.
- `homestead.state.{get, update}` — per-app JSON state (up to 256 KB).
- `homestead.log(...)` — recorded with the run (`GET /v1/apps/{id}/runs`).

## Local-first in-app AI (`homestead.ai`)

Apps stay 100% network-isolated while using the Homestead's configured local (Ollama / LM Studio) or optional cloud model:

- Declare `ai:use` (and `ai:vision` + `blobs:read` for image/PDF blobs) plus `ai: { "required": false, "tiers": ["fast", "vision"], "reason": "..." }` in `manifest.json`.
- Always check `homestead.ai.available()` (or `await hs.ai.available()` in pages) and degrade gracefully when AI is off.
- Prefer structured JSON `schema` with `homestead.ai.extract(...)` / `homestead.ai.classify(...)` / `homestead.ai.generate(...)`.
- Pass blobs by reference (`blobs: ["blobs/bl_..."]`) — never base64 strings.
- Limits: 10s JS CPU time (AI I/O wait is excluded with its own 20–45s timeout), max 3 AI calls per handler run, 64 MB memory, 5,000 host calls. Sandboxes default to deterministic offline `"stub"` responses.

---
name: homestead-handlers-and-ai
description: Writes Homestead QuickJS background handlers, cron schedules, record triggers, cross-app bridges, guest surfaces, and Homestead AI features. Use when adding automation, triggers, scheduled jobs, guest sharing, or AI capabilities to a Homestead app.
---

Homestead handlers are server-side JavaScript files executed inside a fresh QuickJS sandbox on the hub. Handler files are declared in `manifest.json` and are never served to browsers.

## Handler structure

Every handler file defines `run(event)` (sync or `async`). The returned JSON value is stored with the run log:

```js
async function run(event) {
  // event.type: "schedule" | "record.create" | "record.update" | "record.delete" | "call"
  // For triggers: event.path, event.record, event.actor
  // For calls: event.input, event.person (when called from a page via from_pages: true)
  const { results } = homestead.records.list("grocery_items", {
    filter: "checked == false",
    order_by: "create_time",
  });
  homestead.log(`Checked ${results.length} open items`);
  return { count: results.length };
}
```

## Sandbox limits & rules

- **No network (`fetch` does not exist), no filesystem, no Node APIs.**
- **64 MB memory**, **10-second JS CPU limit**, **5,000 `homestead.*` calls**, **500 log lines** per run.
- **Triggers**: Require at least `<collection>:read` permission for the watched collection. An app never sees its own writes, and chained triggers stop at depth 4 to prevent infinite loops.
- **Schedules**: 5-field cron expression in the hub's local time (e.g. `"0 9 * * SUN"`). Missed schedules run once when the hub comes back online.
- **Page-callable handlers**: Set `"from_pages": true` on the handler in `manifest.json` and call `hs.handlers.run("id", input)` from your page. It runs scoped to the signed-in person.

## Available `homestead` APIs in handlers

- `homestead.records.{list, get, create, update, delete}` — automatically translated through the app's bindings.
- `homestead.links.{create(from, kind, to), list(path, opts), delete(from, kind, to)}` — typed cross-collection links for **Bridge** apps (e.g. linking `recipes/rp1` → `grocery_items/gr1` via `"added_item"`).
- `homestead.blobs.{get(path), readText(path)}` — blob metadata or UTF-8 text up to 5 MB (requires `blobs:read`).
- `homestead.state.{get(), update(patch)}` — app-owned JSON Merge Patch state up to 256 KB (use this for settings/checkpoints, never fake records).
- `homestead.surfaces.{publish(surface, opts), get(share)}` — publish read-only guest snapshots (`data` up to 256 KB + `files` list of blob paths). Guests never read raw records; they view the snapshot via `hs.share.content()` and leave one response via `hs.share.respond(value)`.
- `homestead.log(...)` (and `console.log(...)`).

## Homestead AI service (`ai:use`, `ai:vision`)

Never hardcode external API keys or call LLM APIs directly. Declare optional AI config in `manifest.json`:

```json
"permissions": ["receipts:write", "blobs:read", "ai:use", "ai:vision"],
"ai": {
  "required": false,
  "tiers": ["fast", "vision"],
  "default_local_only": false,
  "reason": "Reads totals and merchants from receipt photos."
}
```

- Always prefer `"required": false` and check `homestead.ai.available()` (in handlers) or `await hs.ai.available()` (in pages) so the app degrades gracefully when AI is turned off or quota is reached.
- Handler calls (up to 3 generation calls per run; I/O timeout excluded from 10s JS CPU guard):
  - `homestead.ai.generate({ prompt, system?, tier?, schema?, blobs?, max_tokens? })`
  - `homestead.ai.classify({ text, labels, context?, tier? })`
  - `homestead.ai.extract({ prompt?, text?, blobs?, schema, tier? })`
- Page calls: `hs.ai.capabilities()`, `hs.ai.available()`, `hs.ai.generate(req)`, `hs.ai.stream(req, onDelta, { signal })`, `hs.ai.classify(req)`, `hs.ai.extract(req)`.
- Pass images/PDFs to the `vision` tier using blob paths (`blobs: ["blobs/b123..."]`), which requires `ai:use`, `ai:vision`, and `blobs:read`.

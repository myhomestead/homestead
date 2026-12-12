---
name: homestead-handlers-and-ai
description: Writes Homestead QuickJS server handlers (triggers, schedules, from_pages), typed cross-collection links, guest share surfaces, blob inspection, and local-first homestead.ai calls. Use when adding automation, AI features, or guest sharing to an app.
---

Homestead server handlers run in a fresh **QuickJS** sandbox with zero filesystem access and zero outbound network access (`fetch` does not exist).

## 1. Handler entry point & critical sync rule

**Important:** Inside QuickJS handlers, **all `homestead.*` host calls are SYNCHRONOUS** — including `homestead.records.*` and `homestead.ai.*`. Do not treat them as Promises (unlike browser pages, where `hs.*` is async).

```js
// handlers/tag-item.js
function run(event) {
  homestead.log("received", event.type, event.path || "");
  if (event.type !== "record.create") return { skipped: true };

  // Synchronous host calls:
  const rec = event.record;
  homestead.records.update(rec.path, { status: "triaged" });
  return { ok: true, path: rec.path };
}
```

Declare handlers in `manifest.json`:
```json
"handlers": [
  {
    "id": "tag-item",
    "file": "handlers/tag-item.js",
    "triggers": [{ "collection": "chores", "on": ["create"] }],
    "schedule": "0 8 * * *",
    "from_pages": true
  }
]
```
- `schedule`: 5-field cron in the hub's local time (`event = { type: "schedule", schedule, time }`).
- `triggers`: `on` accepts `"create"`, `"update"`, `"delete"` (`event = { type: "record.create" | "record.update" | "record.delete", path, record, actor }`). Apps never see their own writes, and chained triggers stop at depth 4.
- `from_pages: true`: callable from pages via `await hs.handlers.run("tag-item", input)` (`event = { type: "call", input, person }`).

## 2. Synchronous host APIs (`homestead.*`)

- `homestead.records.{list(coll, opts), get(path), create(coll, body), update(path, patch), delete(path)}` — `list()` returns `{ results, next_page_token }`; `update`/`delete` take full `path`.
- `homestead.links.{create(fromPath, relation, toPath), list(path, opts), delete(fromPath, relation, toPath)}` — typed relationships across collections (e.g. `recipes/rc_1` → `grocery_items/gr_1`).
- `homestead.blobs.{get(path), readText(path)}` — metadata and UTF-8 text (up to 5 MB). From browser pages, `await hs.blobs.inspect(path)` extracts safe PDF/text metadata and preview text.
- `homestead.surfaces.{publish(surfaceId, opts), get(shareId)}` — publish or inspect guest share snapshots.
- `homestead.state.{get(), update(patch)}` — per-app JSON state (up to 256 KB), shared between pages and handlers.
- `homestead.log(...args)` — saved with the run (`GET /v1/apps/{id}/runs`).

## 3. Guest share surfaces (read-only snapshots for extended family)

Guests **never** read raw household tables. Publish an explicit curated snapshot instead:

1. Declare the surface in `manifest.json`:
   ```json
   "surfaces": [{ "id": "packet", "display_name": "Shared Packet", "page": "packet.html" }]
   ```
2. Publish from a page (`await hs.surfaces.publish(...)`) or handler (`homestead.surfaces.publish(...)`):
   ```js
   const share = await hs.surfaces.publish("packet", {
     people: ["people/grandma"],
     data: { title: "Trip Info", items: [...] }, // up to 256 KB
     files: ["blobs/bl_123"],                    // explicit allowlist of blobs
     expire_time: "2026-12-31T23:59:59Z"
   });
   // Share URL for the guest: share.open_link
   ```
3. In `packet.html`, still use `connect()` — when opened with `?share=<id>`, `connect()` populates `hs.share` automatically:
   ```js
   import { connect } from "@homestead/sdk";
   const hs = await connect();
   const { data, files, my_response } = await hs.share.content();
   // Load any allowlisted blob with hs.blobs.url(blobPath)
   // Optional guest reply:
   await hs.share.respond({ note: "Got it, thanks!" });
   ```

## 4. Local-first in-app AI (`homestead.ai`)

Apps stay 100% network-isolated while using the Homestead's configured local (Ollama / LM Studio) or optional cloud provider:

1. Declare scopes & metadata in `manifest.json`:
   ```json
   "permissions": ["documents:write", "blobs:read", "ai:use", "ai:vision"],
   "ai": { "required": false, "tiers": ["fast", "vision"], "reason": "Classifies uploaded PDFs and photos." }
   ```
2. **Always degrade gracefully** when AI is off:
   ```js
   if (!homestead.ai.available()) return { skipped: "ai_off" };
   const { data } = homestead.ai.extract({
     tier: "vision",
     blobs: [rec.file], // pass blob paths by reference — never base64!
     prompt: "Extract merchant, date, and total.",
     schema: {
       type: "object",
       required: ["merchant", "total"],
       properties: { merchant: { type: "string" }, total: { type: "number" } }
     }
   });
   ```
- Available calls:
  - Handlers (sync): `available()`, `capabilities()`, `generate(req)`, `classify({ text, labels, context?, tier? })`, `extract({ prompt?, text?, blobs?, schema, tier? })`.
  - Pages (async): `await hs.ai.{available, capabilities, generate, stream, classify, extract}(...)`.
- **Limits:** 10s JS CPU time (AI I/O wait is excluded with its own 20–45s timeout), max **3 AI calls per handler run**, 64 MB memory, 5,000 host calls. Sandboxes default to deterministic offline `"stub"` responses.

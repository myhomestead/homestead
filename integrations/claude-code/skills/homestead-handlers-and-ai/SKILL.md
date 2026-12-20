---
name: homestead-handlers-and-ai
description: Configures Homebase hooks & custom actions in manifest.json, typed cross-collection links, guest share surfaces, blob inspection, and local-first hs.ai calls. Use when adding automation, AI features, or guest sharing to an app.
---

Homestead uses Homebase's native **Hooks & Actions** engine for backend automation and provides direct async `hs.*` SDK APIs for interactive app pages.

## 1. Declaring Hooks & Actions in `manifest.json`

Declare lifecycle hooks and custom actions right inside `manifest.json` — Homestead provisions them under `<app_id>-<id>` on install and removes them automatically on uninstall:

```json
{
  "hooks": [
    {
      "id": "on-chore-created",
      "collection": "chores",
      "phase": "after",
      "event": "create",
      "filter_cel": "record.done == false"
    }
  ],
  "actions": [
    {
      "id": "triage-chores",
      "description": "Triage pending chores",
      "allow_cel": "actor.is_authenticated == true"
    }
  ]
}
```

- `hooks`: `phase` is `"before"` or `"after"`, `event` is `"create"`, `"update"`, or `"delete"`. Optional `filter_cel`, `worker_id` (defaults to a Pull Worker auto-created for the app), or `http_url` (webhook).
- `actions`: registered as `POST /v1/actions/{app_id}-{id}:invoke` and exposed automatically across REST, CLI, SDK, and MCP.

## 2. Interactive Page SDK (`hs.*`)

Inside app `.tsx` pages (`const hs = await connect()`):
- `await hs.records.{list(coll, opts), listAll(coll, opts), get(path), create(coll, body), update(path, patch), delete(path)}`
- `await hs.links.{create(fromPath, relation, toPath), list(path, opts), delete(fromPath, relation, toPath)}` — typed relationships across collections (e.g. `recipes/rc_1` → `grocery_items/gr_1`).
- `await hs.blobs.{get(path), inspect(path), upload(file), downloadText(path), url(path)}` — metadata, PDF/text preview inspection, and signed media URLs.
- `await hs.surfaces.{publish(surfaceId, opts), get(shareId)}` — publish or inspect guest share snapshots.
- `await hs.state.{get(), update(patch)}` — per-app JSON state (up to 256 KB).

## 3. Guest share surfaces (read-only snapshots for extended family)

Guests **never** read raw household tables. Publish an explicit curated snapshot instead:

1. Declare the surface in `manifest.json`:
   ```json
   "surfaces": [{ "id": "packet", "display_name": "Shared Packet", "page": "packet.html" }]
   ```
2. Publish from a page (`await hs.surfaces.publish(...)`):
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

## 4. Local-first in-app AI (`hs.ai`)

Apps stay 100% network-isolated while using the Homestead's configured local (Ollama / LM Studio) or optional cloud provider:

1. Declare scopes & metadata in `manifest.json`:
   ```json
   "permissions": ["documents:write", "blobs:read", "ai:use", "ai:vision"],
   "ai": { "required": false, "tiers": ["fast", "vision"], "reason": "Classifies uploaded PDFs and photos." }
   ```
2. **Always degrade gracefully** when AI is off:
   ```ts
   if (!(await hs.ai.available())) return;
   const { data } = await hs.ai.extract({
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
- Available calls (async): `await hs.ai.{available, capabilities, generate, stream, classify, extract}(...)`.
- Sandboxes default to deterministic offline `"stub"` responses so UIs can be previewed safely without hitting a live provider.

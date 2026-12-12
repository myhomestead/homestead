---
name: homestead-build-app
description: Builds a new app, or remixes an existing one, for the user's Homestead (their private personal backend for household apps). Use when asked to create, build, scaffold, or remix a Homestead app.
---

You are building an app for a household's Homestead. Homestead has only two built-in primitives (`people` and `blobs`) — every domain collection (`documents`, `grocery_items`, `recipes`, `chores`, `receipts`, etc.) is declared by the apps that use it.

## 1. Before you write code

1. **Inspect what already exists:**
   - Local workspace (`~/homestead`): read `.homestead/schema.json`, `.homestead/homestead.d.ts`, and installed apps under `apps/`.
   - Over MCP: call `describe_homestead`, `list_schemas`, and `get_example` (e.g. `documents`, `grocery-list`, `recipes`, `receipts`, `people`).
2. **Reuse collections when they fit:** Additive optional fields and new enum values merge automatically on install. Otherwise declare your own `collections` in `manifest.json` (`schema_version: 1`, `snake_case` fields, `_time` timestamps, AEP-122 lowercase names).
3. **Never pollute unowned collections:** Put app-specific annotations on another app's collection under `ext.<your_namespace>` and request `<collection>:extend`.

## 2. Canonical bundle skeleton (zero-build React + TSX)

Homestead compiles `.tsx`, `.ts`, and `.jsx` directly in Rust (`oxc`) — **no `npm install`, Node.js, or Vite build step**.

### `manifest.json`
```json
{
  "manifest_version": 1,
  "id": "chores",
  "display_name": "Chore Chart",
  "version": "1.0.0",
  "description": "Weekly household chores with points.",
  "schema_version": 1,
  "collections": [
    {
      "name": "chores",
      "type_name": "chore",
      "id_prefix": "ch",
      "description": "Household chores",
      "fields": [
        { "name": "title", "kind": "string", "required": true },
        { "name": "assignee", "kind": "reference", "collection": "people" },
        { "name": "status", "kind": "enum", "values": ["open", "done"] },
        { "name": "points", "kind": "number" },
        { "name": "done", "kind": "bool" },
        { "name": "due_time", "kind": "timestamp" }
      ]
    }
  ],
  "permissions": ["chores:write", "people:read"],
  "extensions": [],
  "pages": { "entry": "index.html" }
}
```
Exact valid field `kind` values (do NOT invent aliases like `boolean`, `integer`, or `date`):
`string`, `enum` (`values: [...]`), `number`, `bool`, `timestamp`, `money` (`{ amount, currency_code }`), `reference` (`collection: "..."`), `array` (`of: { kind: ... }`), `object` (`fields: [...]`).

### `index.html` + `main.tsx` + `App.tsx`
```html
<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Chore Chart</title>
  <link rel="stylesheet" href="/_homestead/ui.css">
  <link rel="stylesheet" href="/_homestead/ui-runtime.css">
  <link rel="stylesheet" href="./app.css">
</head>
<body>
  <div id="root"></div>
  <script type="module" src="./main.tsx"></script>
</body>
</html>
```
```tsx
// App.tsx — key SDK patterns & gotchas
import { useEffect, useState } from "react";
import { connect } from "@homestead/sdk";
import { Button, Card, CardContent, Input, Toaster, toast } from "@homestead/ui";
import { Plus } from "lucide-react";

export function App() {
  const [hs, setHs] = useState<any>(null);
  const [items, setItems] = useState<any[]>([]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    connect().then(async (client) => {
      setHs(client);
      const { results } = await client.records.list("chores", { order_by: "-create_time" });
      setItems(results);
      stop = client.records.watch("chores", async () => {
        const next = await client.records.list("chores", { order_by: "-create_time" });
        setItems(next.results);
      });
    });
    return () => stop?.();
  }, []);
  // ...
}
```

## 3. Runtime & SDK gotchas (read carefully!)

- **Built-in bare imports** (no `package.json` needed): `"react"`, `"react-dom/client"`, `"@homestead/sdk"`, `"@homestead/ui"`, `"sonner"`, `"lucide-react"`.
- **Pre-compiled CSS — NO live Tailwind JIT!** `/_homestead/ui-runtime.css` is pre-built. Standard utilities (`flex`, `grid`, `gap-*`, `p-*`, `space-y-*`, `text-sm`, `text-muted-foreground`, `bg-card`, `border`, `rounded-lg`) and `@homestead/ui` components work out of the box, but **arbitrary classes like `bg-[#123456]` or `grid-cols-[220px_1fr]` silently do nothing**. Put custom layout/visual rules in a local `./app.css`.
- **Offline works automatically:** `connect()` enables IndexedDB caching, queues offline edits, registers `/sw.js`, and mounts the Homestead home bar automatically (pass `{ offline: false }` or `{ nav: false }` only to opt out). Inspect sync state via `hs.offline.status()` / `hs.offline.subscribe(cb)`.
- **Page SDK is async; check return shapes & arguments:**
  - `hs.records.list(coll, opts)` returns `{ results, next_page_token }` — **not** a bare array (or use `hs.records.listAll(coll, opts)` for a flat array).
  - `hs.records.update(record.path, patch)` and `hs.records.delete(record.path)` take the **full `record.path`** (e.g. `"chores/ch_abc"`), NOT `(collection, id)`.
  - `hs.blobs.upload(file)` returns `{ path, ... }`; render images with `hs.blobs.url(blob.path)` or fetch via `await hs.blobs.download(blob.path)` (never hardcode `/v1/blobs/...` without auth).
  - `hs.me()` and `hs.info()` are async (`await hs.me()`).
- **CEL filter subset:** `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `timestamp("…")`. Always set booleans like `done: false` explicitly on `create()` so `filter: "done == false"` matches.
- **Least privilege & strict CSP:** Request only needed scopes (`<coll>:read`, `<coll>:extend`, `<coll>:write`); avoid `*:read` and never request `people:write`. No inline `<script>`, no external CDNs, no `eval`/`new Function`, no external `http(s)://` URLs.

## 4. Test & install

- **Local workspace (`~/homestead`):** Create `apps/<new-id>/` (or run `homestead new <new-id> --template react` inside `~/homestead`). It appears automatically under **Apps & Registry → Found in your Homestead folder** for 1-click **Preview & Install**.
- **CLI sandbox loop:** `homestead dev apps/<id>` (isolated throwaway sandbox with live reload) → `homestead run <handler>` → `homestead validate apps/<id>` → `homestead deploy apps/<id>`.
- **MCP sandbox loop (remote or without CLI):** `create_sandbox` → `sandbox_install` / `sandbox_patch_files` → `sandbox_run_handler` → `sandbox_preview` → `validate_app` (zero security warnings).

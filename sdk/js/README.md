# Homestead SDK (JavaScript)

Two halves, one shape:

- **Pages** (an app's own pages and shared pages) import the SDK from their
  own origin. Every app origin serves it at `/_homestead/sdk.js`, matching
  the hub's version:

  ```js
  import { connect } from "/_homestead/sdk.js";

  const homestead = await connect();          // signs the page in, via the hub if needed
  const { results } = await homestead.records.list("events", { order_by: "-start_time" });
  await homestead.records.update(results[0].path, { ext: { chores: { done: true } } });
  img.src = homestead.blobs.url("blobs/b…");   // works in <img>
  ```

  On a shared page (opened from an invite, with `?share=`):

  ```js
  const homestead = await connect();
  const { data, files } = await homestead.share.content();
  await homestead.share.respond({ heart: true });
  ```

- **Handlers** get a global `homestead` with the same calls, synchronous
  (see `docs/apps.md`). Add `/// <reference path="homestead.d.ts" />` or
  copy `homestead.d.ts` for types in either half; it's also served at
  `/_homestead/sdk.d.ts`.

Errors throw `HomesteadError` with the API's `status`, `title` and `detail`.
A 401 sends the page back through sign-in.

## Offline-First Caching & Sync

App pages automatically get offline support out of the box (pass `{ offline: false }` to `connect()` to opt out):

- **App shell caching:** Each app origin serves a platform-controlled service worker at `/sw.js` that caches static app shell assets (network-first) while never caching `/v1/*` API responses or auth tokens.
- **Record & state cache:** Reads (`records.list`, `records.listAll`, `records.get`, `state.get`, `info`, `me`, `types`) are cached in IndexedDB per app origin and served automatically when offline.
- **Optimistic mutation queue:** Offline writes (`records.create`, `update`, `delete`, `undelete`, `state.update`) update the local cache immediately, coalesce repeated edits to the same record, and replay in order on reconnect (remapping temporary offline paths to canonical server paths).
- **Status & manual sync:** Observe connection/queue state via `homestead.offline.subscribe(fn)` or trigger a flush with `await homestead.offline.sync()`. The Homestead top nav bar also displays an automatic offline/syncing pill.

Test: `node --test` (Node 22+).

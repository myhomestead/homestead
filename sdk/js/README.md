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

Test: `node --test` (Node 22+).

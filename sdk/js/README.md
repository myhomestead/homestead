# Homestead SDK (JavaScript / TypeScript)

An AEP-native, zero-dependency Client SDK for both **standalone external apps**
(Vite, Next.js, Node/Bun/Deno, CLIs, mobile) and **bundled zero-network
Homestead apps**. See [`docs/aep-client-sdk.md`](../../docs/aep-client-sdk.md).

## 1. Standalone Client (`createClient`)

```ts
import { createClient, cel } from "@homestead2/sdk";
import type { CollectionRecordMap } from "./homestead.d.ts"; // from `homestead typegen`

// Token mode (scripts, Node/Bun, server-side, local dev)
const hs = createClient<CollectionRecordMap>({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

// Typed collection handle + AEP-160 CEL builder + AEP-158 async iterator
for await (const recipe of hs.collection("recipes").iterate({
  where: (r) => r.meal_type.eq("dinner").and(r.servings.gte(4)),
  orderBy: ["-create_time"],
})) {
  console.log(recipe.path, recipe.title);
}

// AEP-134 Merge Patch + AEP-154 ETag optimistic concurrency retry loop
await hs.collection("recipes").mutate("recipes/rp8f3k2m9q", (r) => ({
  servings: (r.servings ?? 2) + 2,
  notes: null,
}));

// AEP-231 batch get, normalized side-loaded expand (depth <= 2 + links:*), links, & blob thumbnails
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});
// page.results[0].author stays canonical "people/alex"; page.included["people/alex"] has the full record
const single = await hs.get("notes/nt-1", { expand: ["author"] });
await hs.links.create("notes/nt-1", "from_document", "documents/doc-1");
const thumbUrl = hs.blobs.url("blobs/bl-1", { variant: "thumb", format: "webp" });

// AEP-231 batch get, AEP-122 polymorphic path shortcuts, FTS5 search, and brokered AI
const batch = await hs.collection("recipes").batchGet(["recipes/rp1", "recipes/rp2"]);
await hs.delete("recipes/rp1");
await hs.undelete("recipes/rp1");
const hits = await hs.search("costco");
```

For external browser apps, pass `auth: { mode: "oauth", clientName: "My App" }`
to use Homestead's built-in **OAuth 2.1 + PKCE S256** flow with automatic
refresh-token rotation.

## 2. Bundled App Pages (`connect`)

Bundled app pages import the SDK directly from their isolated origin at
`/_homestead/sdk.js`:

```js
import { connect } from "/_homestead/sdk.js";

const homestead = await connect(); // signs in via the hub, enables offline cache/outbox
const { results } = await homestead.collection("grocery_items").list({ orderBy: "-create_time" });
img.src = homestead.blobs.url("blobs/b…");
```

## 3. Automation (Hooks & Actions)

Server-side automation uses Homestead's language-agnostic Pull Workers, lifecycle
hooks, and custom actions (see [`docs/hooks-and-actions.md`](../../docs/hooks-and-actions.md)
and [`docs/apps.md`](../../docs/apps.md)).

Test: `npm --prefix sdk/js test` (Node 22+).

# API, JavaScript SDK & OpenAPI

Homestead builds its REST API on the **[API Enhancement Proposals (AEP)](https://aep.dev)** standard from the ground up. Every collection you define immediately gets predictable REST routes, a live OpenAPI 3.1 spec, branded TypeScript types, optimistic concurrency (`ETag` / `If-Match`), cursor pagination, CEL filtering, batch hydration, and offline-first sync via `@myhomestead/sdk`.

---

## 1. Install & Connect (`@myhomestead/sdk`)

```sh
npm install @myhomestead/sdk
```

`@myhomestead/sdk` is a zero-dependency ES module that runs in browsers, Node 22+, Bun, Deno, Vite, Next.js, Electron, CLIs, and Pull Workers.

### Three Ways to Initialize `createClient()`

```ts
import { createClient } from "@myhomestead/sdk";
import type { CollectionRecordMap } from "./homestead.d.ts"; // from `homestead typegen`

// 1. Zero-config inside a Homestead-hosted frontend (--public-dir or Blueprint UI)
const hs = createClient<CollectionRecordMap>();

// 2. Bearer token (Node.js services, CLIs, scripts, AI agents, local dev)
const hs = createClient<CollectionRecordMap>({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN, // or async () => getToken()
});

// 3. OAuth 2.1 + PKCE S256 (external browser / native apps on another origin)
const hs = createClient<CollectionRecordMap>({
  url: "https://api.example.com",
  auth: {
    mode: "oauth",
    clientName: "Task Tracker",
    redirectUri: `${window.location.origin}/callback`,
  },
  offline: true, // IndexedDB cache + offline CEL query engine
});

if (hs.auth && !hs.auth.isSignedIn()) {
  await hs.auth.signIn();
}
// On your callback route:
await hs.auth?.handleCallback();
```

In OAuth mode, the SDK automatically handles Dynamic Client Registration (`POST /oauth/register`), PKCE S256 via Web Crypto, token exchange, and single-flight rotating refresh-token renewal on `401`.

---

## 2. CRUD, Queries, Real-Time Sync & Concurrency

```ts
const tasks = hs.collection("tasks");

// Create & real-time SSE watch
const created = await tasks.create({ title: "Launch Homestead", done: false });
const stop = tasks.watch((ev) => console.log(ev.op, ev.record));

// Type-safe AEP-160 CEL query + AEP-158 async-iterable pagination
for await (const task of tasks.iterate({
  where: (t) => t.done.eq(false).and(t.priority.gte(2)),
  orderBy: ["-create_time"],
  pageSize: 50,
})) {
  console.log(task.path, task.title);
}

// AEP-231 batch get (single round-trip, up to 100 paths)
const batch = await tasks.batchGet(["tasks/ta1", "tasks/ta2"]);

// AEP-134 JSON Merge Patch + AEP-154 ETag optimistic concurrency retry loop
await tasks.mutate("tasks/ta1", (current) => ({
  done: true,
  notes: null, // explicit null deletes optional field
}));

// AEP-122 polymorphic path shortcuts (no need to repeat the collection name)
const doc = await hs.get("documents/do1");
await hs.delete("documents/do1");
await hs.undelete("documents/do1");
const history = await hs.revisions("documents/do1");

// Global hybrid (FTS5 + semantic) search
const hits = await hs.search("quarterly invoice", {
  collections: ["expenses", "documents"],
  limit: 10,
});
```

### Nested Sub-Collections

Use `hs.parent(...)` for nested collections (e.g. `projects/{id}/tasks`):

```ts
const projectTasks = hs.parent("projects/pr1").collection("tasks");
await projectTasks.create({ title: "Write launch post" });
```

---

## 3. Side-Loaded `expand`, Cross-Record Links & Blobs

Avoid N+1 queries without mutating canonical AEP-122 resource shapes or breaking `ETag` / merge-patch semantics. Pass `expand` (depth up to 2, max 16 clauses, max 200 targets) on `list`, `get`, or `batchGet`:

```ts
// Side-loads referenced records, blobs, and links into `included` / `links`
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});
// `page.results[0].author` stays canonical "users/alex"
const author = page.included?.["users/alex"];
const doc = page.included?.["documents/doc-1"];

// Single-record expand
const { record, included, links } = await hs.get("notes/nt-1", {
  expand: ["author", "links:*"],
});

// Cross-record links (`GET/POST/DELETE /v1/links`)
await hs.links.create("notes/nt-1", "from_document", "documents/doc-1");
const edges = await hs.links.list("notes/nt-1", { relation: "from_document" });
await hs.links.delete("notes/nt-1", "from_document", "documents/doc-1");

// Media variants (`thumb`, `view`, `poster`, `original`)
const thumb = hs.blobs.url("blobs/bl-1", { variant: "thumb", format: "webp" });
```

Every side-loaded record and blob runs through the caller's permission rules—unauthorized or missing targets are omitted cleanly without leaking existence. When `offline: true` is enabled, `included` records are cached in IndexedDB automatically.

---

## 4. Tri-State Proposals, Revisions & Operations in the SDK

When a policy, `before_*` hook, or guardrail requires human approval, mutating calls return `202 Accepted` with an AEP-151 `Operation` (`done: false`):

```ts
// Branch explicitly on 200 vs 202
const res = await hs.collection("expenses").update("expenses/exp-laptop", {
  status: "approved",
});

if (hs.isOperation(res)) {
  console.log("Paused for review:", res.metadata?.proposal);
  const done = await hs.operations.wait(res);
  console.log("Approved result:", done.response);
}

// Or await approval automatically over SSE
const approved = await hs.collection("expenses").update(
  "expenses/exp-laptop",
  { status: "approved" },
  { wait: true, timeoutMs: 60_000 },
);

// Build a custom review UI ("Pending My Approval" queue)
const mine = await hs.proposals.list({ status: "pending", canDecide: true });
await hs.proposals.requestChanges(mine[0], "Please attach the receipt blob.");
await hs.proposals.approve(mine[0], { note: "Looks good" });
await hs.proposals.undo(mine[0]);
```

---

## 5. Type-Safe CEL Filter Builder & Offline Evaluator

The SDK ships a zero-dependency CEL builder (`cel`) and matching offline evaluator (`evaluateCel`) aligned with Homestead's server-side CEL filter engine:

- Comparisons: `eq` (`==`), `ne` (`!=`), `lt` (`<`), `lte` (`<=`), `gt` (`>`), `gte` (`>=`)
- String & array methods: `contains`, `startsWith`, `endsWith`
- Membership & presence: `in` (`field in [...]` and `cel.in(val, field)`), `cel.has(field)` (`has(field.path)`)
- Boolean combinators: `and` (`&&`), `or` (`||`), `not` (`!`)
- Values: strings, numbers, booleans, `null`, `cel.timestamp(isoOrDate)`, and dotted paths (`r.total.amount.gt(100)`)

Because `evaluateCel` matches the server's AST semantics, `collection.list({ filter })` and `collection.list({ where })` work identically against cached IndexedDB data offline.

---

## 6. Live TypeScript Codegen & OpenAPI 3.1

Generate live branded TypeScript types or export OpenAPI 3.1 from your running server (or let `homestead dev --typegen src/homestead.d.ts` keep them updated on every save):

```sh
homestead typegen --out src/homestead.d.ts   # GET /v1/types:typescript
homestead openapi --out openapi.json         # GET /v1/openapi.json
```

Generated types include branded AEP-122 paths (`UserPath`, `BlobPath`, `ExpensePath`) and `CollectionRecordMap`, giving full autocomplete on collection names, fields, enums, CEL filters, and references.

### What `GET /v1/openapi.json` Includes

Synthesized live from your SQLite `collections` and `actions` tables:
- Every collection's AEP endpoints (`GET`/`POST /v1/{collection}`, `:batchGet`, `GET`/`PATCH`/`DELETE /v1/{collection}/{id}`, `:undelete`, `/revisions`) with `x-aep-resource` metadata and both `200` and `202` (`Operation`) responses.
- Every registered Custom Action (`POST /v1/{collection}:{name}`, `POST /v1/{collection}/{id}:{name}`) with real `input_schema` and `output_schema`, plus `x-homestead-hooks` annotations.
- Core endpoints (`/v1/search`, `/v1/types`, `/v1/changes`, `/v1/blobs`, `/v1/proposals`, `/v1/operations`, `/v1/ai/*`) and RFC 9457 `ProblemDetails`.

### Bearer-Only CORS for External Apps

Frontends hosted directly by Homestead (`--public-dir` or Blueprint UIs) call `/v1/*` same-origin. External apps (like Vite at `http://localhost:5173` or an OAuth-connected web app) use strict bearer-only CORS:
- Allows loopback origins (`localhost`, `127.0.0.1`, `[::1]`) and registered OAuth client `redirect_uris`.
- Never sends `Access-Control-Allow-Credentials`, preventing cross-origin cookie CSRF.
- Exposes `ETag` and allows `Authorization`, `Content-Type`, `If-Match`, and `X-Homestead-Schema-Version`.

---

## 7. AEP Standards Quick Reference

| AEP / RFC | Implemented In Homestead |
| --- | --- |
| **AEP-122** | Canonical paths (`expenses/ex8f3k2m`, `blobs/bl...`, `users/alex`) |
| **AEP-131–135** | Standard `Get`, `List`, `Create` (optional caller `?id=`), `Update` (RFC 7396 Merge Patch), `Delete` |
| **AEP-136** | Custom methods (`:undelete`, `:batchGet`, `:explain`, `:attenuate`, `:approve`, `:undo`, custom actions) |
| **AEP-151** | Long-Running Operations (`202 Accepted` on Proposals and async Custom Actions) |
| **AEP-154** | `ETag` + `If-Match` optimistic concurrency |
| **AEP-158** | Cursor pagination (`max_page_size`, `page_token`, `next_page_token`) |
| **AEP-160** | CEL `filter` query subset |
| **AEP-162 & 164** | Append-only revisions (`{path}/revisions`) and soft delete + `:undelete` |
| **AEP-231** | `POST /v1/{collection}:batchGet` |
| **RFC 9457** | Structured `application/problem+json` errors |

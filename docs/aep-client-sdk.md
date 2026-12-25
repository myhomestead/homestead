# AEP-Native Client SDK & OpenAPI

Status: Active design & implementation.

## 1. Motivation: Why AEP Enables a Better Client SDK

Most single-binary personal backends expose a bespoke REST
API: opaque unprefixed IDs, a custom filter string grammar, no ETags, ad-hoc
partial updates, no standard revision or soft-delete model, and no
resource-annotated OpenAPI spec. That forces every language SDK to be
hand-maintained and pushes concurrency control, offline merging, and CLI
tooling onto application code.

Homestead is built on the **API Enhancement Proposals ([AEP](https://aep.dev))**
standard from the ground up:

| AEP / RFC | What Homestead Already Implements | What It Unlocks in the Client SDK |
| --- | --- | --- |
| **AEP-122** | Canonical resource paths (`recipes/rp8f3k2m9q`, `blobs/bl…`, `users/sam`) | Branded TypeScript path types, compile-time reference safety, and polymorphic `hs.get(path)` / `hs.update(path)` |
| **AEP-131–135** | Standard `Get`, `List`, `Create` (with caller-chosen `id`), `Update` (RFC 7396 JSON Merge Patch), `Delete` | Predictable typed `collection(name)` handles and idempotent offline creates |
| **AEP-136** | Custom methods (`:undelete`, `:inspect`, `:runHandler`, `:generate`, `:batchGet`) | Uniform, discoverable action methods without ad-hoc custom routes |
| **AEP-154** | `ETag` (`"r3"`) + `If-Match` preconditions | Built-in `mutate(path, fn)` CAS retry loop (zero silent lost updates) |
| **AEP-158** | Cursor pagination (`max_page_size`, `page_token`, `next_page_token`) | Universal `for await` async-iterable pagination (`collection.iterate()`) |
| **AEP-160** | Documented subset of CEL for `filter` | Type-safe CEL filter builder that compiles to AEP-160 CEL **and** executes offline against IndexedDB |
| **AEP-162 & 164** | Append-only revisions (`{path}/revisions`) and soft delete + `:undelete` | 1-line Undo and version history in every app |
| **AEP-231** | `POST /v1/{collection}:batchGet` | Eliminates N+1 queries when hydrating typed references |
| **OpenAPI 3.1 + `x-aep-resource`** | Live schema-driven `GET /v1/openapi.json` | Multi-language SDK codegen (Python, Go, Swift, Rust) and zero-code `aepcli` support |
| **RFC 9457** | Problem Details errors (`status`, `title`, `detail`, `code`) | Deterministic SDK retry / conflict / auth error handling |

Combined with Homestead's **OAuth 2.1 + PKCE**, **offline-first IndexedDB
sync**, **FTS5 global search**, **MCP server**, and **brokered local-first AI
(`homestead.ai`)**, this lets external web apps, mobile apps, scripts, and
bundled zero-network apps all share one cohesive backend without a global
privileged hook model.

---

## 2. Hub Capabilities

### 2.1 Live AEP OpenAPI Specification (`GET /v1/openapi.json`)

The hub synthesizes an OpenAPI 3.1 document directly from the live SQLite
`collections` table:

- Every dynamic collection schema in `#/components/schemas/{TypeName}` carries
  an **`x-aep-resource`** extension:
  ```json
  {
    "type": "homestead.local/recipe",
    "singular": "recipe",
    "plural": "recipes",
    "patterns": ["recipes/{recipe_id}"]
  }
  ```
- Documents every collection's standard AEP endpoints:
  - `GET /v1/{collection}` (`max_page_size`, `page_token`, `filter`, `order_by`, `show_deleted`)
  - `POST /v1/{collection}` (optional `?id=`, AEP-133)
  - `POST /v1/{collection}:batchGet` (AEP-231)
  - `GET /v1/{collection}/{id}` (returns `ETag`)
  - `PATCH /v1/{collection}/{id}` (`application/merge-patch+json`, `If-Match`)
  - `DELETE /v1/{collection}/{id}` (soft delete, `If-Match`)
  - `POST /v1/{collection}/{id}:undelete` (AEP-136 / AEP-164)
  - `GET /v1/{collection}/{id}/revisions` (AEP-162)
- Also documents core Homestead endpoints (`/v1/search`, `/v1/types`,
  `/v1/changes`, `/v1/blobs`, `/v1/ai/capabilities`, `/v1/ai:generate`), Bearer
  security scheme, and RFC 9457 `ProblemDetails`.
- Scoped for app principals just like `GET /v1/types:typescript`; admins and
  members see all registered collections.

### 2.2 Batch Get (`POST /v1/{collection}:batchGet`, AEP-231)

Hydrating a list of typed references (`author`, `photo`, linked records) without
N+1 requests:

- **Request:**
  ```json
  { "paths": ["recipes/rp8f3k2m9q", "recipes/rp2k9m4x1a"] }
  ```
  (Up to 100 paths per request. Every path must belong to `{collection}`.)
- **Response:**
  ```json
  { "results": [ { "path": "recipes/rp8f3k2m9q", ... }, { "path": "recipes/rp2k9m4x1a", ... } ] }
  ```
- **Semantics:** Preserves input order, checks caller read permissions on every
  resource, and fails atomically with `404 Not Found` if any requested path does
  not exist or is not visible to the caller (never leaking existence).

### 2.3 Branded AEP-122 TypeScript Generation (`GET /v1/types:typescript`)

Generated TypeScript definitions include branded resource path types for every
collection (plus `BlobPath` and `UserPath`):

```ts
export type BlobPath = `blobs/${string}`;
export type UserPath = `users/${string}`;
export type RecipePath = `recipes/${string}`;

export interface Recipe extends Resource {
  path: RecipePath;
  title: string;
  servings?: number;
  meal_type?: "breakfast" | "lunch" | "dinner" | "dessert";
  photo?: BlobPath;
  author?: UserPath;
}

export interface CollectionRecordMap {
  users: User;
  recipes: Recipe;
}

export interface CollectionPathMap {
  users: UserPath;
  recipes: RecipePath;
}
```

Passing `CollectionRecordMap` to `createClient<CollectionRecordMap>(...)` gives
end-to-end autocomplete for collection names, fields, enum values, CEL filters,
and reference paths.

### 2.4 Safe Bearer-Only CORS for External Clients

Bundled apps on `*.apps.<hub>` call `/v1/*` same-origin. External browser apps
(e.g. a local Vite or Next.js frontend at `http://localhost:5173`, or an
OAuth-connected web app) send cross-origin requests with `Authorization: Bearer`.

The hub applies a strict, **bearer-only** CORS middleware on `/v1/*`, `/oauth/*`,
and `/.well-known/*`:

- **Allowed origins:**
  1. Loopback origins (`http://localhost:*`, `http://127.0.0.1:*`, `http://[::1]:*`)
     for frictionless local development.
  2. Any origin matching a registered OAuth client's `redirect_uris` in SQLite.
- **Zero CSRF exposure:** `Access-Control-Allow-Credentials` is **never** sent,
  so browser session cookies are never accepted cross-origin.
- **Headers:**
  - `Access-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS`
  - `Access-Control-Allow-Headers: Authorization, Content-Type, If-Match, X-Homestead-Schema-Version`
  - `Access-Control-Expose-Headers: ETag`
  - `Vary: Origin`

---

## 3. Client SDK Architecture (`sdk/js`)

One zero-dependency ES module (`sdk/js/homestead.js` + `sdk/js/homestead.d.ts`)
serves Node 22+, Bun, Deno, Vite, Next.js, Electron, CLIs, and Pull Workers via
`createClient({ url, ... })`.

### 3.1 Authentication Modes (`createClient`)

```ts
import { createClient } from "@myhomestead/sdk";
import type { CollectionRecordMap } from "./homestead.d.ts";

// Mode A: Static or dynamic Bearer token (scripts, CLIs, server-side, local dev)
const hs = createClient<CollectionRecordMap>({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN, // or async () => getToken()
});

// Mode B: OAuth 2.1 + PKCE (external browser / native apps)
const hs = createClient<CollectionRecordMap>({
  url: "https://ellis.example.com",
  auth: {
    mode: "oauth",
    clientName: "Meal Planner",
    redirectUri: `${window.location.origin}/callback`,
  },
  offline: true,
});

if (hs.auth && !hs.auth.isSignedIn()) {
  await hs.auth.signIn(); // Dynamic client registration + PKCE S256 -> Homestead consent UI
}
// On callback route:
await hs.auth?.handleCallback();
```

When configured with `auth: { mode: "oauth" }`, the SDK handles:
- Dynamic client registration (`POST /oauth/register`, cached in storage)
- PKCE S256 challenge/verifier generation via Web Crypto (`crypto.subtle`)
- Authorization code exchange (`POST /oauth/token`)
- Automatic transparent access-token refresh on `401` using the rotating
  30-day refresh token, with single-flight deduplication so concurrent requests
  never race and revoke the refresh token.

### 3.2 Typed Collections, Polymorphic Paths & Concurrency (`mutate`)

```ts
const recipes = hs.collection("recipes");

// AEP-160 typed CEL filter + AEP-158 async-iterable pagination
for await (const recipe of recipes.iterate({
  where: (r) => r.meal_type.eq("dinner").and(r.servings.gte(4)),
  orderBy: ["-create_time"],
  pageSize: 50,
})) {
  console.log(recipe.path, recipe.title);
}

// AEP-231 batch get (single round-trip)
const batch = await recipes.batchGet(["recipes/rp1", "recipes/rp2"]);

// AEP-134 JSON Merge Patch + AEP-154 ETag CAS retry loop
await recipes.mutate("recipes/rp1", (current) => ({
  servings: (current.servings ?? 2) + 2,
  notes: null, // RFC 7396: explicit null deletes field
}));

// AEP-122 polymorphic path helpers (no need to repeat the collection name)
const doc = await hs.get("documents/do1");
await hs.delete("documents/do1");
await hs.undelete("documents/do1");
const history = await hs.revisions("documents/do1");

// Global FTS5 search
const hits = await hs.search("costco", { collections: ["receipts", "documents"], limit: 10 });
```

### 3.3 Type-Safe CEL Builder & Offline CEL Evaluator (`cel` / `evaluateCel`)

The SDK provides a tiny, zero-dependency CEL builder (`cel`) and matching
offline evaluator (`evaluateCel`) aligned with the exact documented subset in
`crates/core/src/filter.rs`:

- Comparisons: `eq` (`==`), `ne` (`!=`), `lt` (`<`), `lte` (`<=`), `gt` (`>`),
  `gte` (`>=`)
- String & array methods: `contains` (`.contains(...)` — substring on strings,
  exact element membership on arrays), `startsWith` (`.startsWith(...)`),
  `endsWith` (`.endsWith(...)`)
- Membership & presence: `in` (`field in [...]` and `cel.in(val, field)` for
  array elements / object keys), `cel.has(field)` (`has(field.path)`)
- Boolean combinators: `and` (`&&`), `or` (`||`), `not` (`!`)
- Values: strings (double- or single-quoted, escaped), numbers, booleans,
  `null`, and `cel.timestamp(isoOrDate)` (`timestamp("...")`)
- Nested dotted paths: `r.total.amount.gt(100)` → `total.amount > 100`

Because `evaluateCel(filter, record)` implements the exact same AST semantics
in JavaScript, `collection.list({ filter })` and `collection.list({ where })`
filter cached IndexedDB records accurately even while offline.

### 3.4 CLI Codegen (`homestead typegen` & `homestead openapi`)

```sh
homestead typegen --out src/homestead.d.ts   # GET /v1/types:typescript
homestead openapi --out openapi.json         # GET /v1/openapi.json
```

Both commands reuse the active CLI session from `homestead login` and work
against local or reverse-proxied Homestead servers.

### 3.5 Normalized Side-Loaded `expand`, `/v1/links`, & Blob Variants

To avoid N+1 round trips without mutating AEP-122 resource shapes or breaking
`ETag` / JSON Merge Patch semantics, `GET /v1/{collection}` and
`POST /v1/{collection}:batchGet` accept an `expand` parameter (up to depth 2,
at most 16 clauses, and at most 200 deduplicated targets):

```ts
// Side-loads referenced records, blobs, and cross-record links into `included` / `links`
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});
// `page.results[0].author` stays canonical `"users/alex"`
const author = page.included?.["users/alex"];
const doc = page.included?.["documents/doc-1"];

// Single-record expand routes cleanly through `:batchGet`
const { record, included, links } = await hs.get("notes/nt-1", {
  expand: ["author", "links:*"],
});

// Cross-record links (`GET/POST/DELETE /v1/links`)
await hs.links.create("notes/nt-1", "from_document", "documents/doc-1");
const edges = await hs.links.list("notes/nt-1", { relation: "from_document" });
await hs.links.delete("notes/nt-1", "from_document", "documents/doc-1");

// Server-side blob media variants (`thumb`, `view`, `poster`, `original`)
const thumb = hs.blobs.url("blobs/bl-1", { variant: "thumb", format: "webp" });
```

Security and offline behavior:
- Every side-loaded record and blob is checked against the caller's scopes,
  owner visibility, and ACL rules; unauthorized or missing targets are silently
  omitted (never leaking existence).
- When offline mode is enabled, returned `included` records are automatically
  cached under their respective collections in IndexedDB, and offline `list` /
  `get` / `batchGet` calls hydrate `included` directly from the local cache.

---

## 4. Long-Running Operations & Future AEP Extensions

- **AEP-151 Long-Running Operations (`operations/{id}`, implemented):** Used across proposal-gated writes (`202 Accepted`) and async Custom Actions, with `hs.isOperation(res)`, `hs.operations.wait(path)`, and `{ wait: true }` support. See [Access & Proposals](access-and-proposals.md).
- **Planned follow-on extensions:** **AEP-155 Request Idempotency (`request_id`)** and **AEP-232/234 Batch Writes** for single-round-trip offline outbox flushing and safe automatic retries on non-idempotent custom methods.

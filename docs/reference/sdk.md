# JavaScript / TypeScript SDK Reference

`@myhomestead/sdk` is a zero-dependency ES module for browsers, Node 22+, Bun, Deno, Vite, Next.js, Electron, CLIs, and Pull Workers.

```sh
npm install @myhomestead/sdk
```

Generate live branded TypeScript types from your running server (or automatically on save with `homestead dev --typegen src/homestead.d.ts`):

```sh
homestead typegen --out src/homestead.d.ts
```

---

## 1. Initialization (`createClient`)

```ts
import { createClient } from "@myhomestead/sdk";
import type { CollectionRecordMap } from "./homestead.d.ts";

// 1. Zero-config inside a Homestead-hosted frontend (--public-dir or Blueprint UI)
const hs = createClient<CollectionRecordMap>();

// 2. Bearer token (Node.js, scripts, agents, Pull Workers)
const hs = createClient<CollectionRecordMap>({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN, // string | () => string | null | Promise<string | null>
});

// 3. External SPA / mobile app (OAuth 2.1 + PKCE S256 + Offline IndexedDB cache)
const hs = createClient<CollectionRecordMap>({
  url: "https://api.example.com",
  auth: {
    mode: "oauth",
    clientName: "My App",
    redirectUri: `${window.location.origin}/callback`,
  },
  offline: true,
});
```

### `CreateClientOptions`

| Option | Type | Description |
| --- | --- | --- |
| `url` | `string` | Base URL of Homestead (optional in Homestead-hosted frontends). |
| `token` | `string \| (() => string \| null \| Promise<...>)` | Static Bearer token or async getter. |
| `auth` | `OAuthOptions` | `{ mode: "oauth", clientName, redirectUri, scopes? }` for OAuth 2.1 + PKCE S256. |
| `offline` | `boolean` | Enable IndexedDB cache, offline CEL query evaluation, and queued mutations (default `false`). |
| `offlineStore` / `offlineDbName` | `unknown` / `string` | Custom offline store (e.g. `createMemoryOfflineStore()` for tests) or IndexedDB name. |
| `fetch` | `typeof fetch` | Custom `fetch` implementation. |

---

## 2. Collections, Records & Links

### Typed Collection Handle (`hs.collection(name)`)

| Method | Signature / Notes |
| --- | --- |
| `list(params?)` | `{ filter?, where?, orderBy?, maxPageSize?, pageToken?, expand?, fields? }` → `Promise<ListResult<T>>` (`results`, `next_page_token`, `included?`, `links?`). |
| `listAll(params?)` | Exhausts cursor pagination and returns `Promise<T[]>`. |
| `iterate(params?)` | `AsyncGenerator<T>` yielding records page-by-page. |
| `get(idOrPath, opts?)` | Fetch one record; pass `{ expand: [...] }` to return `{ record, included, links }`. |
| `batchGet(paths, opts?)` | Single round-trip fetch of up to 100 paths (`POST /v1/{collection}:batchGet`). |
| `create(body, opts?)` | Create record (`{ id?, wait?, timeoutMs? }`). Returns `T \| Operation<T>`. |
| `update(path, patch, opts?)` | RFC 7396 JSON Merge Patch (`{ etag?, wait?, timeoutMs? }`). Pass `null` to clear optional fields. |
| `mutate(path, updater, opts?)` | Read-modify-write loop retrying automatically on `412` ETag conflicts (`{ maxRetries? }`). |
| `delete(path, opts?)` | Soft-delete (`{ etag?, force?, wait?, timeoutMs? }`). |
| `undelete(path, opts?)` | Restore soft-deleted record. |
| `revisions(path)` | List append-only AEP-162 revision history. |
| `watch(onChange, opts?)` | Real-time SSE subscription (`/v1/changes:stream`) with automatic long-poll fallback; returns `unsubscribe()`. |

### Polymorphic Shortcuts & `hs.records`

```ts
// Nested subcollection (`projects/{id}/tasks` or wildcard `projects/-`)
const tasks = hs.parent("projects/pr1").collection("tasks");

// Polymorphic AEP-122 path shortcuts (collection inferred from path)
const rec = await hs.get("documents/do1");
await hs.update("documents/do1", { title: "Updated" });
await hs.mutate("documents/do1", (cur) => ({ views: (cur.views ?? 0) + 1 }));
await hs.delete("documents/do1");
await hs.undelete("documents/do1");
const hist = await hs.revisions("documents/do1");

// Multi-collection real-time SSE watch (`"*"` or array of collection names)
const stop = hs.records.watch(["expenses", "payouts"], (ev) => {
  console.log(ev.collection, ev.op, ev.record);
});
```

`hs.records` also exposes `listAll(collection, opts?)`, `iterate(collection, opts?)`, `get(path, opts?)`, `batchGet(collection, paths, opts?)`, `mutate(path, updater, opts?)`, `delete(path, opts?)`, `undelete(path, opts?)`, `revisions(path)`, and `watch(collection | string[], onChange, opts?)`.

### Cross-Record Links (`hs.links`)

- `hs.links.list(path, { relation?, direction? })`
- `hs.links.create(fromPath, relation, toPath, waitOpts?)`
- `hs.links.delete(fromPath, relation, toPath, waitOpts?)`

### Search (`hs.search`, `hs.searchDetailed`)

- `hs.search(query, { collections?, filter?, mode?, fields?, recencyBoost?, limit? })` → `Promise<SearchHit[]>`
- `hs.searchDetailed(query, opts?)` → `Promise<{ results, mode_used }>`
- `hs.reindexSearch({ collection?, force? })` (superuser only)

---

## 3. Error Handling (`HomesteadError`) & Offline Sync (`hs.offline`)

### `HomesteadError`

Every non-2xx HTTP response throws a `HomesteadError` parsed from RFC 9457 `application/problem+json`:

```ts
import { HomesteadError } from "@myhomestead/sdk";

try {
  await hs.collection("payouts").create({ amount: 50 }, { id: invocationId });
} catch (err) {
  if (err instanceof HomesteadError && err.status === 409) {
    // Already created on a prior attempt (`err.status`, `err.title`, `err.code`, `err.message`)
  } else {
    throw err;
  }
}
```

### Offline Sync Controller (`hs.offline`)

When `createClient({ offline: true })` is enabled (or with `createMemoryOfflineStore()` in tests), `hs.offline` manages IndexedDB caching and the queued mutation outbox:

| Method | Signature | Description |
| --- | --- | --- |
| `status()` | `() => OfflineStatus` | Returns `{ online, pending, syncing, lastSyncTime, conflicts }`. |
| `subscribe(fn)` | `(listener: (s: OfflineStatus) => void) => () => void` | Subscribe to online/pending/conflict state changes; returns `unsubscribe()`. |
| `sync()` | `() => Promise<OfflineSyncResult>` | Flush queued mutations (`{ synced, remaining, conflicts }`). |
| `pending()` | `() => Promise<OfflineMutation[]>` | List queued offline mutations awaiting sync. |
| `isPending(path)` | `(path: string) => boolean` | Check if a record has un-synced local mutations. |
| `clearCache(opts?)` | `({ includePending?: boolean }) => Promise<void>` | Clear cached records (and optionally pending mutations). |
| `discardConflict(id)` | `(id: number) => Promise<void>` | Drop a permanently failed queued mutation from `conflicts`. |

---

## 4. CEL Query Builder & Offline Evaluator

```ts
import { cel, evaluateCel } from "@myhomestead/sdk";

// Typed proxy inside `where`
const page = await hs.collection("expenses").list({
  where: (e) =>
    e.status.in(["submitted", "approved"])
      .and(e.amount.gte(100))
      .and(e.merchant.contains("Cloud"))
      .and(cel.has(e.receipt)),
});

// Evaluate the exact same CEL filter against in-memory objects
const matches = evaluateCel('amount >= 100 && status != "rejected"', myRecord);
```

Exported `cel` helpers: `cel.field(path)`, `cel.proxy<T>()`, `cel.timestamp(dateOrIso)`, `cel.has(field)`, `cel.in(val, field)`, `cel.expr(raw)`, `cel.and(...)`, `cel.or(...)`, `cel.not(expr)`.

Field methods: `eq`, `ne`, `lt`, `lte`, `gt`, `gte`, `contains`, `startsWith`, `endsWith`, `in`, `and`, `or`, `not`.

---

## 5. Proposals, Operations & Tri-State Helpers

```ts
import { isOperation } from "@myhomestead/sdk";

const res = await hs.collection("expenses").update("expenses/exp1", { status: "approved" });
if (hs.isOperation(res)) { // or isOperation(res)
  // Resolves when done === true; inspect `completed.response` or `completed.error` (ProblemDetails)
  const completed = await hs.operations.wait(res, { timeoutMs: 60_000 });
}
```

| Namespace | Methods & Return Shapes |
| --- | --- |
| `hs.isOperation(val)` | TypeScript type guard checking for `202 Accepted` AEP-151 `Operation<T>` (`{ path, id, done, metadata, response?, error? }`). |
| `hs.operations` | `list({ done?, maxPageSize? })` → `Promise<Operation[]>`; `get(path)` → `Promise<Operation<T>>`; `wait(path, { timeoutMs?, signal? })` → `Promise<Operation<T>>` (resolves on completion with `response` or `error`); `cancel(path)` → `Promise<Operation<T>>`. |
| `hs.proposals` | `list({ status?, canDecide?, maxPageSize? })` → `Promise<Proposal[]>` (array directly); `get(path \| Proposal)` → `Promise<ProposalDetail>`; `create(req, waitOpts?)`; `approve(path \| Proposal, { edits?, note?, force? })`; `reject(path \| Proposal, { reason? })`; `requestChanges(path \| Proposal, note \| { note })`; `revise(path \| Proposal, { changes, title?, reason?, note? })`; `undo(path \| Proposal)`. |

---

## 6. Auth, Users, Groups, Grants & Policies

External browser apps using OAuth 2.1 PKCE work out of the box with Homestead's [Bearer-Only CORS](../authentication.md#bearer-only-cors-for-external-apps) (loopback origins + registered `redirect_uris`). `OAuthOptions` accepts `{ mode: "oauth", clientName?, redirectUri?, scope?, storage?, storageKey? }`.

| Namespace | Key Methods |
| --- | --- |
| `hs.auth` | `config()`, `me()`, `signUp(...)`, `signInWithPassword(...)`, `signInSuperuser(...)`, `bootstrapSuperuser(...)`, `signOut()`, `changePassword(...)`, `requestPasswordReset(...)`, `confirmPasswordReset(...)`, `createInvite(...)`, `getSettings()`, `updateSettings(...)`, `listSuperusers()`, `createSuperuser(...)`, `deleteSuperuser(...)`, `startOAuth(...)`, `oauthProviders.{list,upsert,delete}`, `identities.{list,unlink}`, `startDeviceFlow(...)`, `pollDeviceToken(...)`, `approveDevice(...)`, `denyDevice(...)`, plus OAuth PKCE methods (`isSignedIn()`, `signIn()`, `handleCallback()`, `refresh()`) when `auth: { mode: "oauth" }` is configured |
| `hs.users` | `list`, `get`, `create`, `update`, `delete`, `setPassword`, `createPasswordResetToken`, `revokeSessions`, `impersonate` |
| `hs.groups` | `list`, `get`, `create`, `update`, `delete`, `listMembers`, `addMember(group, { member, role?, expire_time? })`, `removeMember` |
| `hs.grants` | `list({ subject?, resource?, effect? })`, `forRecord(path)`, `create({ subject, resource, verbs?, effect?, fields?, condition?, expire_time? })`, `delete` |
| `hs.tokens` | `attenuate({ scopes?, ttl_seconds?, expire_time?, cel_constraint? })` |
| `hs.policies` | `explain({ verb, resource, actor?, input? })` |

---

## 7. Blobs, AI, Schemas, Custom Actions & Pull Workers

| Namespace | Key Methods |
| --- | --- |
| `hs.blobs` | `upload(file, { owner? })`, `get(path)`, `url(path, { variant?, format? })`, `download(path, opts?)`, `downloadText(path)`, `inspect(path)`, `reprocess(path)`, `delete(path, waitOpts?)` |
| `hs.ai` | `available()`, `capabilities()`, `generate(req)`, `stream(req, onDelta?, opts?)`, `classify({ text, labels, context?, tier? })`, `extract({ prompt?, text?, blobs?, schema, tier? })` |
| `hs.schemas` | `list()`, `get(name)`, `create(spec, waitOpts?)`, `update(name, patch, waitOpts?)`, `delete(name, { force?, ...waitOpts })` |
| `hs.actions` | `list`, `get`, `create`, `update`, `delete`, `invoke<R>(target, input?, waitOpts?)` → `Promise<R \| Operation<R>>` (sync actions return `{ output }`; async or proposal-gated actions return `202` `Operation`). Also available via `hs.collection(name).action(actionName, ...)`. |
| `hs.hooks` / `hs.workers` / `hs.invocations` | CRUD management (`list`, `get`, `create`, `update`, `delete`), `workers.rotateToken(id)`, `invocations.replay(id)` |
| `hs.openapi()` / `hs.info()` | Fetch live OpenAPI 3.1 JSON or server info. |

### Pull Worker Runner (`hs.worker`)

```ts
const worker = hs.worker("payout-worker", {
  token: process.env.HOMESTEAD_WORKER_TOKEN, // hbw_... token
  concurrency: 4,     // parallel jobs (default 1)
  waitMs: 25_000,     // long-poll timeout
  maxItems: 5,        // max invocations per poll
  leaseSeconds: 60,   // initial lease duration
  onError: (err) => console.error(err),
});
```

- **Handlers:** `.beforeCreate(col, fn)`, `.beforeUpdate(col, fn)`, `.beforeDelete(col, fn)`, `.afterCreate(col, fn)`, `.afterUpdate(col, fn)`, `.afterDelete(col, fn)`, `.action(nameOrKey, fn)`, plus `.pollOnce()`, `.start()`, and `.stop()`.
- **Handler `ctx` fields:** `invocation_id` (immutable across retries), `attempt`, `kind`, `collection`, `record_id`, `path`, `actor`, `before` (prior record on update/delete), `next` (candidate record on `before_*`), `record` (committed record on `after_*`), `changed_fields`, `hs` (scoped `HomesteadClient` when `token_mode` is `"scoped"` or `"delegated_actor"`, or `null` when `token_mode: "none"`), and `heartbeat(secs?)`.
- **`before_*` decision return values:**
  - `{ decision: "allow" }` (or `undefined`)
  - `{ decision: "mutate", patch: { ... } }` (fields must be permitted by `mutates_fields` if set)
  - `{ decision: "reject", status: 422, title?: "...", detail?: "...", field_errors?: { ... } }`
  - `{ decision: "require_proposal", title?: "...", reason: "...", patch?: { ... } }` *(requires `can_require_proposal: true` on the hook)*


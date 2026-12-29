# Querying, Search & Realtime

Homestead gives you four complementary ways to read data—all enforcing the exact same Permissions v2 visibility and field redaction rules:

1. **Structured CEL Queries & Cursor Pagination** (`GET /v1/{collection}`)
2. **Side-Loaded Hydration & Batch Fetching** (`?expand=` and `:batchGet`)
3. **Hybrid Full-Text + Semantic Search** (`GET /v1/search`)
4. **Real-Time SSE Streams & Offline IndexedDB Sync** (`/v1/changes:stream`, `watch()`, `offline: true`)

---

## 1. Filtering, Sorting & Pagination

Homestead implements AEP-160 CEL filtering and AEP-158 cursor pagination on every collection.

<!-- tabs:start -->
#### TypeScript SDK (Typed Builder)
```ts
const tasks = hs.collection("tasks");

// Type-safe CEL builder + async-iterable cursor pagination
for await (const task of tasks.iterate({
  where: (t) => t.done.eq(false).and(t.priority.gte(2)),
  orderBy: ["-priority", "-create_time"],
  pageSize: 50,
})) {
  console.log(task.path, task.title);
}

// Single page with raw filter string
const page = await tasks.list({
  filter: 'status == "open" && title.contains("launch")',
  orderBy: ["-create_time"],
  maxPageSize: 25,
});
```

#### CLI
```sh
homestead query tasks \
  --filter 'done == false && priority >= 2' \
  --order-by '-create_time' \
  --limit 20
```

#### REST (`curl`)
```sh
curl -G "http://localhost:8787/v1/tasks" \
  -H "Authorization: Bearer $HOMESTEAD_TOKEN" \
  --data-urlencode 'filter=done == false && priority >= 2' \
  --data-urlencode 'order_by=-create_time' \
  --data-urlencode 'max_page_size=25'
```
<!-- tabs:end -->

### Supported CEL Filter Operators

| Category | Syntax / SDK Helper | Example |
| --- | --- | --- |
| Comparisons | `==`, `!=`, `<`, `<=`, `>`, `>=` (`eq`, `ne`, `lt`, `lte`, `gt`, `gte`) | `amount > 100 && status != "void"` |
| Strings | `.contains()`, `.startsWith()`, `.endsWith()` | `merchant.startsWith("Blue")` |
| Membership | `in` (`field.in([...])` or `cel.in(val, field)`) | `status in ["submitted", "approved"]` · `"urgent" in tags` |
| Presence | `has(field)` (`cel.has(field)`) | `has(receipt)` |
| Boolean logic | `&&`, `\|\|`, `!` (`and`, `or`, `not`) | `!(archived == true)` |
| Nested paths | Dotted access | `total.amount >= 500` |
| Timestamps | `timestamp("...")` (`cel.timestamp(date)`) | `create_time >= timestamp("2026-12-01T00:00:00Z")` |

> [!TIP]
> For collections using `default_posture: "owner_and_grants"`, Homestead pushes ownership and grant filtering directly into indexed SQLite `WHERE` clauses. Verify pushdown on any rule with `homestead explain` (check `sql_pushdown: true`).

---

## 2. Side-Loaded `?expand=` & `:batchGet`

Avoid N+1 queries without mutating canonical AEP-122 resource shapes or breaking `ETag` / merge-patch semantics.

### Side-Loaded `expand`

Pass `expand` (depth up to 2, max 16 clauses, max 200 targets) on `list`, `get`, or `batchGet`. Referenced records stay canonical paths on the primary object, while the hydrated records are side-loaded into `included` (and cross-record edges into `links`):

```ts
// List notes + side-load author, nested receipt.document, and linked records
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});

for (const note of page.results) {
  // `note.author` stays canonical "users/alex"
  const author = page.included?.[note.author];
  console.log(note.title, "by", author?.display_name);
}

// Single-record expand
const { record, included, links } = await hs.get("notes/nt1", {
  expand: ["author", "links:*"],
});
```

Every expanded target runs through the caller's permission rules—unauthorized or missing records are silently omitted without leaking existence.

### Batch Get (`:batchGet`)

Fetch up to **100 records** in a single round trip (`POST /v1/{collection}:batchGet`):

```ts
const records = await hs.collection("expenses").batchGet([
  "expenses/exp1",
  "expenses/exp2",
  "expenses/exp3",
]);
```

---

## 3. Hybrid Search (FTS5 + Semantic)

Every non-excluded field is automatically indexed in SQLite FTS5—and optionally embedded for semantic/hybrid ranking. Query across one or all collections while respecting permissions and field redaction:

<!-- tabs:start -->
#### TypeScript SDK
```ts
const hits = await hs.search("quarterly cloud invoice", {
  collections: ["expenses", "documents"],
  filter: 'status != "void"',
  mode: "hybrid", // "auto" | "hybrid" | "fts" | "semantic"
  recencyBoost: true,
  limit: 10,
});

// Or inspect which mode was used:
const { results, mode_used } = await hs.searchDetailed("quarterly cloud invoice");
```

#### CLI
```sh
homestead search "quarterly cloud invoice" \
  --collection expenses \
  --mode hybrid \
  --recency-boost \
  --limit 10

# Rebuild FTS5 & semantic index (superuser only)
homestead search reindex --collection expenses
```

#### MCP (`search_records`)
```json
{
  "query": "quarterly cloud invoice",
  "collection": "expenses,documents",
  "mode": "hybrid",
  "fields": ["merchant", "amount", "status"],
  "limit": 10
}
```
<!-- tabs:end -->

> [!NOTE]
> **Zero redaction leaks:** `/v1/search` re-verifies every candidate hit against the caller's redacted view of the record, so hidden fields (like `internal_audit_note` when `!actor.is_agent`) can never be discovered via search queries.

---

## 4. Real-Time SSE Streams (`watch()`)

Homestead streams live committed changes over Server-Sent Events at `GET /v1/changes:stream` with:
- Per-caller permission filtering and field redaction
- Optional collection and CEL filtering
- Automatic resumption via `Last-Event-ID`
- Instant disconnect on token or session revocation

```ts
// Watch a single collection (returns an unsubscribe function)
const stop = hs.collection("tasks").watch(
  (event) => {
    console.log(event.op, event.path, event.record);
  },
  {
    where: (t) => t.done.eq(false),
  },
);

// Or watch multiple collections (or "*")
const stopAll = hs.records.watch(["expenses", "payouts"], (ev) => {
  console.log(ev.collection, ev.op, ev.record);
});

// Clean up on unmount
stop();
stopAll();
```

If an environment blocks long-lived SSE connections, `@myhomestead/sdk` falls back automatically to long-polling `/v1/changes`.

---

## 5. Offline-First Sync (IndexedDB + Local CEL)

Enable `offline: true` in `createClient()` to cache records (including `?expand=` side-loaded targets) in IndexedDB and evaluate CEL queries locally with `evaluateCel`—matching the server's exact filter semantics:

```ts
const hs = createClient<CollectionRecordMap>({
  url: "https://api.example.com",
  auth: {
    mode: "oauth",
    clientName: "Field Notes",
    redirectUri: `${window.location.origin}/callback`,
  },
  offline: true,
});

// Works online or offline against cached records using the same CEL filter
const openTasks = await hs.collection("tasks").list({
  where: (t) => t.done.eq(false),
});
```

---

## Next Steps

<!-- cards:start -->
- [Authentication & Tokens](authentication.md) — Sign in humans, apps, and headless agents cleanly.
- [Permissions & Multi-Tenancy](permissions.md) — Control row visibility, field redaction, and public access.
- [JS / TS SDK Reference](reference/sdk.md) — Full `CollectionClient`, `cel`, and `offline` API reference.
<!-- cards:end -->

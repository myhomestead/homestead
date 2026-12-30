# Querying, search, and realtime

Homestead provides four ways to read data. All four enforce the same Permissions v2 visibility and field redaction rules:

1. Structured CEL queries and cursor pagination (`GET /v1/{collection}`)
2. Side-loaded hydration and batch fetching (`?expand=` and `:batchGet`)
3. Hybrid FTS5 and semantic search (`GET /v1/search`)
4. Real-time SSE streams and offline IndexedDB sync (`/v1/changes:stream`, `watch()`, `offline: true`)

---

## Filter, sort, and paginate

Homestead implements AEP-160 CEL filtering and AEP-158 cursor pagination on every collection.

<!-- tabs:start -->
#### TypeScript SDK
```ts
const tasks = hs.collection("tasks");

// Type-safe CEL builder with async-iterable cursor pagination
for await (const task of tasks.iterate({
  where: (t) => t.done.eq(false).and(t.priority.gte(2)),
  orderBy: ["-priority", "-create_time"],
  pageSize: 50,
})) {
  console.log(task.path, task.title);
}

// Single page with a raw CEL filter string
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

### Supported CEL filter operators

| Category | Syntax and SDK helper | Example |
| --- | --- | --- |
| Comparisons | `==`, `!=`, `<`, `<=`, `>`, `>=` (`eq`, `ne`, `lt`, `lte`, `gt`, `gte`) | `amount > 100 && status != "void"` |
| Strings | `.contains()`, `.startsWith()`, `.endsWith()` | `merchant.startsWith("Blue")` |
| Membership | `in` (`field.in([...])` or `cel.in(val, field)`) | `status in ["submitted", "approved"]`, `"urgent" in tags` |
| Presence | `has(field)` (`cel.has(field)`) | `has(receipt)` |
| Boolean logic | `&&`, `\|\|`, `!` (`and`, `or`, `not`) | `!(archived == true)` |
| Nested paths | Dotted field access | `total.amount >= 500` |
| Timestamps | `timestamp("...")` (`cel.timestamp(date)`) | `create_time >= timestamp("2026-12-01T00:00:00Z")` |

> [!TIP]
> For collections that use `default_posture: "owner_and_grants"`, Homestead pushes ownership and grant checks into indexed SQLite `WHERE` clauses. Run `homestead explain` and check `sql_pushdown: true` to confirm pushdown on any rule.

---

## Side-load relations with `?expand=` and `:batchGet`

Use `?expand=` and `:batchGet` to avoid N+1 round trips without changing canonical AEP-122 paths or `ETag` behavior.

### Side-loaded `expand`

Pass `expand` (up to depth 2, 16 clauses, and 200 targets) to `list`, `get`, or `batchGet`. Primary records keep canonical paths such as `"users/alex"`, while Homestead places hydrated targets in `included` and cross-record edges in `links`:

```ts
// Side-load author, nested receipt.document, and linked records
const page = await hs.collection("notes").list({
  expand: ["author", "receipt.document", "links:from_document"],
});

for (const note of page.results) {
  const author = page.included?.[note.author];
  console.log(note.title, "by", author?.display_name);
}

// Single-record expand
const { record, included, links } = await hs.get("notes/nt1", {
  expand: ["author", "links:*"],
});
```

Every expanded target passes through the caller's permission rules. Unauthorized or missing targets are omitted without leaking existence.

### Batch get (`:batchGet`)

Fetch up to 100 records in one request with `POST /v1/{collection}:batchGet`:

```ts
const records = await hs.collection("expenses").batchGet([
  "expenses/exp1",
  "expenses/exp2",
  "expenses/exp3",
]);
```

---

## Run hybrid FTS5 and semantic search

Homestead indexes every searchable field in SQLite FTS5 and can embed records for semantic ranking. Query one or more collections while preserving permissions and field redaction:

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

// Inspect which search mode Homestead used
const { results, mode_used } = await hs.searchDetailed("quarterly cloud invoice");
```

#### CLI
```sh
homestead search "quarterly cloud invoice" \
  --collection expenses \
  --mode hybrid \
  --recency-boost \
  --limit 10

# Rebuild FTS5 and semantic indexes (superuser only)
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
> `/v1/search` checks every candidate hit against the caller's redacted view of the record. Redacted fields (such as `internal_audit_note` when `!actor.is_agent`) never leak through search queries.

---

## Subscribe to real-time SSE streams (`watch()`)

`GET /v1/changes:stream` streams committed changes over Server-Sent Events (SSE) with four guarantees:
- Per-caller permission filtering and field redaction
- Optional collection and CEL filtering
- Resumption with `Last-Event-ID`
- Immediate disconnect when a token or session is revoked

```ts
// Watch one collection (returns an unsubscribe function)
const stop = hs.collection("tasks").watch(
  (event) => {
    console.log(event.op, event.path, event.record);
  },
  {
    where: (t) => t.done.eq(false),
  },
);

// Watch multiple collections (or "*")
const stopAll = hs.records.watch(["expenses", "payouts"], (ev) => {
  console.log(ev.collection, ev.op, ev.record);
});

// Clean up on unmount
stop();
stopAll();
```

If a network blocks long-lived SSE connections, `@myhomestead/sdk` falls back to long-polling `/v1/changes`.

---

## Enable offline-first IndexedDB sync

Pass `offline: true` to `createClient()` to cache records (including `?expand=` targets) in IndexedDB and evaluate CEL queries locally with `evaluateCel`. Local evaluation matches the server's CEL filter rules:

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

// Runs online or offline against cached records with the same CEL filter
const openTasks = await hs.collection("tasks").list({
  where: (t) => t.done.eq(false),
});
```

Use `hs.offline` to inspect sync status, pending mutations, and conflicts. See [JavaScript and TypeScript SDK reference](reference/sdk.md#error-handling-homesteaderror-and-offline-sync-hsoffline).

---

## Next steps

<!-- cards:start -->
- [Authentication and tokens](authentication.md): Sign in humans, apps, and headless agents.
- [Permissions and multi-tenancy](permissions.md): Control row visibility, field redaction, and public access.
- [JavaScript and TypeScript SDK reference](reference/sdk.md): Read the full `CollectionClient`, `cel`, and `hs.offline` reference.
<!-- cards:end -->

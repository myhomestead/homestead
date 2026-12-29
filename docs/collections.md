# Collections, Relations & Files

Homestead ships with two built-in data primitives—**`users`** (app accounts) and **`blobs`** (content-addressed files). Everything else is a dynamic **collection** you define via `homestead.yaml`, the Admin Console (**Data**, `#/data`), the CLI, or `POST /v1/types`.

Every collection you create immediately gains AEP REST endpoints (`/v1/{collection}`), live OpenAPI 3.1, branded TypeScript types (`homestead typegen`), optimistic concurrency (`etag`), soft delete + revision history, FTS5 search, SSE streaming, and MCP tools.

---

## 1. Defining a Collection

<!-- tabs:start -->
#### `homestead.yaml`
```yaml
collections:
  invoices:
    type_name: invoice
    prefix: in
    description: Customer invoices with line items and receipt files
    fields:
      - { name: invoice_number, kind: string, required: true, immutable: true, pattern: "^INV-[0-9]{4,}$" }
      - { name: status, kind: enum, values: [draft, sent, paid, void], default: draft }
      - { name: total, kind: money, required: true }
      - { name: customer, kind: reference, collection: users, required: true }
      - { name: receipt, kind: reference, collection: blobs }
      - { name: tags, kind: array, of: { kind: string }, max_items: 10, unique_items: true }
      - { name: issued_at, kind: timestamp, default_now: true }
```

#### CLI
```sh
homestead collection create invoices \
  --type-name invoice \
  --prefix in \
  --description "Customer invoices" \
  --fields '[
    {"name":"invoice_number","kind":"string","required":true,"immutable":true},
    {"name":"status","kind":"enum","values":["draft","sent","paid","void"],"default":"draft"},
    {"name":"total","kind":"money","required":true},
    {"name":"customer","kind":"reference","collection":"users","required":true}
  ]'
```

#### TypeScript SDK
```ts
await hs.schemas.create({
  name: "invoices",
  type_name: "invoice",
  id_prefix: "in",
  description: "Customer invoices",
  fields: [
    { name: "invoice_number", kind: "string", required: true, immutable: true },
    { name: "status", kind: "enum", values: ["draft", "sent", "paid", "void"], default: "draft" },
    { name: "total", kind: "money", required: true },
    { name: "customer", kind: "reference", collection: "users", required: true },
  ],
});
```
<!-- tabs:end -->

### System Envelope Fields (Automatic on Every Record)

Every record automatically carries these top-level metadata fields—you never need to declare them (and they are reserved names):

| Field | Example | Meaning |
| --- | --- | --- |
| `path` | `"invoices/in8f3k2m9q"` | Canonical AEP-122 resource path (`{collection}/{id}`). |
| `id` | `"in8f3k2m9q"` | Lowercase, letter-prefixed identifier (max 63 chars; auto-generated or caller-supplied via `?id=`). |
| `parent` | `"projects/pr1"` | Present only on nested subcollection records. |
| `owner` | `"users/alex"` or `"groups/finance"` | Record owner used by `is_owner(actor, record)` and approval routing. |
| `created_by` | `"users/alex"` | Principal that created the record. |
| `create_time`, `update_time` | `"2026-12-29T18:00:00Z"` | Canonical RFC 3339 UTC timestamps. |
| `delete_time` | `"2026-12-29T19:00:00Z"` | Present on soft-deleted records until `:undelete`. |
| `etag` | `"W/\"...\""` | Optimistic concurrency tag checked via `If-Match`. |
| `ext` | `{ "my_app": { ... } }` | Optional app-namespaced extension map for non-schema metadata. |

---

## 2. The 10 Field Kinds & Constraints

| Kind | Value Shape | Supported Constraints |
| --- | --- | --- |
| `string` | UTF-8 string | `min_length`, `max_length` (Unicode scalar counts), `pattern` (regex) |
| `enum` | Fixed string value | `values: [...]` |
| `number` | JSON floating-point number | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` |
| `integer` | Whole JSON integer | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` |
| `bool` | `true` / `false` | — |
| `timestamp` | RFC 3339 UTC string | `default_now: true` stamps current UTC time on create |
| `money` | `{ "amount": 42.5, "currency_code": "USD" }` | Validated structured money object |
| `reference` | Canonical path (e.g. `"users/alex"`) | `collection: "<name>"` — validated format, expandable via `?expand=`, traversable in CEL up to depth 2 |
| `array` | JSON array | `of: { kind: ... }`, `min_items`, `max_items`, `unique_items` |
| `object` | Nested structured object | `fields: [...]` (recursively typed up to depth 16) |

### Field Modifiers

Every field also supports:
- `required: true` — must be non-null on create and cannot be cleared to `null` on `PATCH`.
- `default: <value>` — applied automatically on create when omitted or `null`.
- `default_now: true` — on `string` or `timestamp`, stamps current RFC 3339 UTC time on create.
- `immutable: true` — once set to a non-null value, cannot be changed or cleared on `PATCH` (ideal for IDs, ledger keys, or audit stamps).
- `searchable: false` — opt a field out of FTS5 and semantic search indexing.
- `description: "..."` — surfaced in OpenAPI 3.1, TypeScript JSDoc, Admin Console, and MCP `list_schemas`.

---

## 3. Relations: References, Nested Subcollections & Links

Homestead gives you three clean ways to model relationships—choose the one that fits your access pattern:

### 1. Typed `reference` Fields (1-to-1 / Many-to-1)

Store another record's canonical path (like `users/alex` or `blobs/bl_9f2a`) directly on the record:

```yaml
fields:
  - { name: assignee, kind: reference, collection: users }
  - { name: project, kind: reference, collection: projects, required: true }
```

- Hydrate related records without N+1 round trips using `?expand=assignee,project` (see [Querying, Search & Realtime](querying-and-realtime.md)).
- Traverse references directly inside CEL permission rules up to depth 2 (e.g. `record.project.owner == actor.principal`).

### 2. Nested Subcollections (Parent-Child Ownership)

Attach a child collection under a parent collection (e.g. `projects/{id}/tasks`) by setting `parent`:

```yaml
collections:
  projects:
    fields:
      - { name: name, kind: string, required: true }
  tasks:
    parent: projects
    fields:
      - { name: title, kind: string, required: true }
```

```ts
// Scope writes and queries under a specific parent
const projectTasks = hs.parent("projects/pr1").collection("tasks");
await projectTasks.create({ title: "Launch v1" });

// Query across ALL parents using the AEP `-` wildcard
const allTasks = await hs.parent("projects/-").collection("tasks").list();
```

Deleting a parent record rejects if live children exist unless you pass `{ force: true }` to cascade soft-delete.

### 3. Cross-Record Links (Many-to-Many Graph Edges)

Connect any two records across any collections with named relations (`/v1/links`)—without adding join tables:

```ts
await hs.links.create("notes/nt1", "from_document", "documents/doc1");
const edges = await hs.links.list("notes/nt1", { relation: "from_document" });
await hs.links.delete("notes/nt1", "from_document", "documents/doc1");

// Side-load linked targets in a single query
const { record, included, links } = await hs.get("notes/nt1", {
  expand: ["links:from_document"],
});
```

---

## 4. Files & Content-Addressed Blobs (`blobs/{id}`)

Uploaded files are stored content-addressed in `<db>.files/` and referenced by canonical path (`blobs/{id}`), never as bloated base64 inside SQLite records.

```ts
// Upload a file (browser File or Blob / Node.js Blob)
const blob = await hs.blobs.upload(file, { owner: "groups/finance" });
// => { path: "blobs/bl_9f2a1c", content_type: "image/jpeg", size: 184220, ... }

// Attach the blob path to a record via a reference field
await hs.collection("expenses").create({
  merchant: "Blue Bottle Coffee",
  amount: 18,
  receipt: blob.path,
});

// Render an optimized media variant (`thumb`, `view`, `poster`, `original`)
const thumbUrl = hs.blobs.url(blob.path, { variant: "thumb", format: "webp" });

// Extract PDF / OCR / plain-text metadata using Homestead's built-in preprocessor
const preview = await hs.blobs.inspect(blob.path);
```

> [!NOTE]
> Blobs follow the exact same Permissions v2 rules as records. Callers need `blobs:read` / `blobs:write` scopes plus ownership or a matching grant on `blobs/{id}`. When passed to [Brokered AI](ai.md) (`vision` tier), Homestead verifies `blobs:read` + `ai:vision` and streams bytes directly to the model.

---

## 5. Revisions, Soft Delete & Optimistic Concurrency

- **Optimistic concurrency (`ETag` / `If-Match`):** Every `PATCH` supports `If-Match` to prevent silent lost updates. In the SDK, `hs.collection("tasks").mutate(path, (current) => ({ ... }))` automatically retries on `412 Precondition Failed`.
- **Append-only revisions (AEP-162):** Every write records a snapshot readable at `GET /v1/{path}/revisions` (`hs.revisions(path)` or MCP `list_revisions`).
- **Soft delete & restore (AEP-164):** `DELETE /v1/{path}` stamps `delete_time` instead of destroying history, and `POST /v1/{path}:undelete` (`hs.undelete(path)`) restores the record cleanly.

---

## Next Steps

<!-- cards:start -->
- [Querying, Search & Realtime](querying-and-realtime.md) — Filter with CEL, hydrate with `?expand=`, run hybrid search, and subscribe with `watch()`.
- [Permissions & Multi-Tenancy](permissions.md) — Lock down collections and individual fields with Permissions v2.
- [CLI & `homestead.yaml` Reference](reference/cli-and-yaml.md) — Full field schema and manifest reference.
<!-- cards:end -->

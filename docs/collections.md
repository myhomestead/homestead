# Collections, relations, and files

Homestead includes two built-in collections: `users` for application accounts and `blobs` for content-addressed files. Every other collection is dynamic. You define collections in `homestead.yaml`, the **Data** view (`#/data`), the CLI, or `POST /v1/types`.

Creating a collection adds AEP REST endpoints (`/v1/{collection}`), live OpenAPI 3.1 entries, TypeScript types (`homestead typegen`), `etag` concurrency checks, soft delete with revision history, FTS5 search, SSE streaming, and MCP tools.

---

## Define a collection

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

### Automatic record envelope fields

Homestead adds these top-level metadata fields to every record. Their names are reserved and cannot be used as custom field names.

| Field | Example | Meaning |
| --- | --- | --- |
| `path` | `"invoices/in8f3k2m9q"` | Canonical AEP-122 resource path (`{collection}/{id}`). |
| `id` | `"in8f3k2m9q"` | Lowercase, letter-prefixed identifier up to 63 characters. Auto-generated or supplied via `?id=`. |
| `parent` | `"projects/pr1"` | Canonical parent path on nested subcollection records. |
| `owner` | `"users/alex"` or `"groups/finance"` | Record owner checked by `is_owner(actor, record)` and approval routing. |
| `created_by` | `"users/alex"` | Principal that created the record. |
| `create_time`, `update_time` | `"2026-12-29T18:00:00Z"` | Canonical RFC 3339 UTC timestamps. |
| `delete_time` | `"2026-12-29T19:00:00Z"` | Timestamp set on soft-deleted records until `:undelete`. |
| `etag` | `"W/\"...\""` | Optimistic concurrency tag checked with `If-Match`. |
| `ext` | `{ "my_app": { ... } }` | Optional app-namespaced map for non-schema metadata. |

---

## Field kinds and constraints

Homestead supports 10 field kinds:

| Kind | Value shape | Supported constraints |
| --- | --- | --- |
| `string` | UTF-8 string | `min_length`, `max_length` (Unicode scalar counts), `pattern` (regex) |
| `enum` | Fixed string value | `values: [...]` |
| `number` | JSON floating-point number | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` |
| `integer` | Whole JSON integer | `minimum`, `maximum`, `exclusive_minimum`, `exclusive_maximum`, `multiple_of` |
| `bool` | `true` or `false` | None |
| `timestamp` | RFC 3339 UTC string | `default_now: true` stamps current UTC time on create |
| `money` | `{ "amount": 42.5, "currency_code": "USD" }` | Validated structured money object |
| `reference` | Canonical path (for example `"users/alex"`) | `collection: "<name>"`. Validated format, expandable with `?expand=`, and traversable in CEL up to depth 2. |
| `array` | JSON array | `of: { kind: ... }`, `min_items`, `max_items`, `unique_items` |
| `object` | Nested structured object | `fields: [...]` (recursively typed up to depth 16) |

### Field modifiers

Any field definition also accepts these modifiers:
- `required: true` requires a non-null value on create and blocks setting the field to `null` on `PATCH`.
- `default: <value>` applies a static default on create when the field is omitted or `null`.
- `default_now: true` stamps the current RFC 3339 UTC timestamp on create for `string` and `timestamp` fields.
- `immutable: true` prevents changing or clearing a field after it holds a non-null value.
- `searchable: false` excludes the field from FTS5 and semantic search indexes.
- `description: "..."` appears in OpenAPI 3.1, TypeScript JSDoc, the Admin Console, and MCP `list_schemas`.

---

## Model relations

Homestead offers three ways to link records.

### Typed `reference` fields (one-to-one and many-to-one)

Store another record's canonical path (such as `users/alex` or `blobs/bl_9f2a`) in a `reference` field:

```yaml
fields:
  - { name: assignee, kind: reference, collection: users }
  - { name: project, kind: reference, collection: projects, required: true }
```

Use `?expand=assignee,project` to side-load referenced records in one request. See [Querying, search, and realtime](querying-and-realtime.md). You can also traverse references in CEL permission rules up to depth 2 (for example `record.project.owner == actor.principal`).

### Nested subcollections (parent-child ownership)

Attach a child collection under a parent collection by setting `parent`:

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
// Scope writes and queries under one parent
const projectTasks = hs.parent("projects/pr1").collection("tasks");
await projectTasks.create({ title: "Launch v1" });

// Query across all parents with the AEP "-" wildcard
const allTasks = await hs.parent("projects/-").collection("tasks").list();
```

Deleting a parent record fails if live children exist unless you pass `{ force: true }` to cascade soft-delete.

### Cross-record links (many-to-many edges)

Connect any two records across any collections with named links at `/v1/links`:

```ts
await hs.links.create("notes/nt1", "from_document", "documents/doc1");
const edges = await hs.links.list("notes/nt1", { relation: "from_document" });
await hs.links.delete("notes/nt1", "from_document", "documents/doc1");

// Side-load linked targets in one request
const { record, included, links } = await hs.get("notes/nt1", {
  expand: ["links:from_document"],
});
```

---

## Store files as blobs (`blobs/{id}`)

Homestead stores uploaded files content-addressed in `<db>.files/` and references them by canonical path (`blobs/{id}`), rather than base64 inside SQLite rows.

```ts
// Upload a file (browser File, browser Blob, or Node.js Blob)
const blob = await hs.blobs.upload(file, { owner: "groups/finance" });
// Returns { path: "blobs/bl_9f2a1c", content_type: "image/jpeg", size: 184220, ... }

// Attach the blob path to a record through a reference field
await hs.collection("expenses").create({
  merchant: "Blue Bottle Coffee",
  amount: 18,
  receipt: blob.path,
});

// Build a URL for a derived media variant (thumb, view, poster, or original)
const thumbUrl = hs.blobs.url(blob.path, { variant: "thumb", format: "webp" });

// Extract PDF, OCR, or plain-text metadata with the built-in preprocessor
const preview = await hs.blobs.inspect(blob.path);
```

> [!NOTE]
> Blobs follow the same Permissions v2 rules as records. Callers need `blobs:read` or `blobs:write` scopes plus ownership or a matching grant on `blobs/{id}`. When you pass a blob to [Brokered AI](ai.md) (`vision` tier), Homestead checks `blobs:read` and `ai:vision` and streams bytes to the model.

---

## Revisions, soft delete, and optimistic concurrency

- **Optimistic concurrency (`ETag` and `If-Match`).** Every `PATCH` supports `If-Match` to prevent lost updates. In the SDK, `hs.collection("tasks").mutate(path, (current) => ({ ... }))` retries automatically on `412 Precondition Failed`.
- **Append-only revisions (AEP-162).** Every write saves a revision readable at `GET /v1/{path}/revisions` (`hs.revisions(path)` or MCP `list_revisions`).
- **Soft delete and restore (AEP-164).** `DELETE /v1/{path}` sets `delete_time` instead of erasing history. Call `POST /v1/{path}:undelete` (`hs.undelete(path)`) to restore the record.

---

## Next steps

<!-- cards:start -->
- [Querying, search, and realtime](querying-and-realtime.md): Filter with CEL, hydrate with `?expand=`, run hybrid search, and subscribe with `watch()`.
- [Permissions and multi-tenancy](permissions.md): Restrict collections and individual fields with Permissions v2.
- [CLI and homestead.yaml reference](reference/cli-and-yaml.md): Read the full field schema and manifest reference.
<!-- cards:end -->

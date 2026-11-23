# Design: App-Defined Schemas, Agent Meshing, and the Homestead App SDK

Status: Approved design — ready for implementation (see [`docs/tasks/README.md`](./tasks/README.md)).

## 1. Core Principles

1. **Homestead only owns platform primitives.**
   - Built-in record collection: **`people`** (identity, roles, passkeys, invites, sharing).
   - Built-in file storage: **`blobs`** (content-addressed files).
   - **No built-in domain types and no starter schema templates.** Receipts, tasks, recipes, photos, workouts, budgets, and everything else are defined by the apps that use them.
2. **Every app declares its own schema—with no website required.**
   - **Bundled web apps** declare `collections` in `manifest.json`.
   - **Native mobile / external apps** pass their `collections` right inside the **sign-in / registration handshake** (`POST /oauth/register` and `AppConfig` in `homestead-client`). An indie iOS/Android/TestFlight app needs zero web hosting to connect to a family's Homestead.
3. **App-local collection names, bound to household-owned collections.**
   - Every app talks to Homestead using its own declared collection names (e.g. `recipes`).
   - On the Homestead, a **binding table** maps `(app_id, app_collection) -> (household_collection, optional field_map/filter/defaults)`.
   - Zero naming collisions between apps, clean human-owned collections in the data explorer, and a single source of truth when two apps are meshed.
4. **Agents help schemas mesh—including compiled native mobile apps.**
   - **Native reuse** for local/agent-built web apps (inspect `GET /v1/types` and reuse existing collections).
   - **Declarative bindings** for 1-to-1 overlapping schemas (hub transparently translates reads, writes, patches, ETags, CEL filters, `order_by`, and `/v1/changes` offline sync).
   - **Agent-written bridges** for cross-domain workflows (sandboxed JS trigger handlers + `links` table + actor loop protection).
5. **Two-tier schema evolution for auto-updating apps.**
   - **Additive changes** (new optional field, new enum value, relaxing `required`, new non-colliding collection) apply automatically with zero user interruption.
   - **Breaking changes** (field type change, removing/renaming mapped fields, adding a new required field) open an agent-assisted Proposal while versioned bindings let mixed v1/v2 devices coexist safely.

---

## 2. Schema Format

Used identically in `manifest.json` (bundled apps), `POST /oauth/register` (native sign-in), and `POST /v1/apps/{id}:syncSchema` (evolution):

```json
{
  "schema_version": 1,
  "collections": [
    {
      "name": "recipes",
      "type_name": "recipe",
      "description": "Family recipes and cooking instructions",
      "id_prefix": "rp",
      "fields": [
        { "name": "title", "kind": "string", "required": true, "description": "Recipe name" },
        { "name": "servings", "kind": "number", "description": "Number of servings" },
        { "name": "meal_type", "kind": "enum", "values": ["breakfast", "lunch", "dinner", "dessert"] },
        { "name": "photo", "kind": "reference", "collection": "blobs" },
        { "name": "author", "kind": "reference", "collection": "people" },
        {
          "name": "ingredients",
          "kind": "array",
          "of": {
            "kind": "object",
            "fields": [
              { "name": "item", "kind": "string", "required": true },
              { "name": "quantity", "kind": "string" }
            ]
          }
        }
      ]
    }
  ]
}
```

### Supported Field Kinds
- `string`
- `enum` (`values: string[]`)
- `number`
- `bool`
- `timestamp` (RFC 3339, normalized to canonical UTC)
- `money` (`{ amount: number, currency_code: string }`)
- `reference` (`collection: string` — `"people"`, `"blobs"`, or any collection declared by the app or already on the Homestead)
- `array` (`of: Kind`)
- `object` (`fields: Field[]` — enables rich structured/nested data without abusing untyped JSON)

### Identifier Rules (AEP-122)
- Collection `name`: lowercase ASCII, starts with a letter, `[a-z0-9_]`, max 48 chars. Reserved names: `people`, `blobs`, `apps`, `invites`, `sessions`, `shares`, `notifications`, `proposals`, `sandboxes`, `backups`, `changes`, `types`, `examples`, `bindings`, `homestead`, `oauth`, `auth-events`, `access-log`, `app-approvals`, `agent-connections`, `oauth-requests`.
- `id_prefix`: optional 2 lowercase letters; defaults to first 2 letters of `name`.

---

## 3. Storage Model (SQLite)

### `collections` Table
Replaces the hardcoded `schema::collections()` list (except `people`, which is seeded/built-in as a platform primitive):

```sql
CREATE TABLE IF NOT EXISTS collections (
    name         TEXT PRIMARY KEY,
    type_name    TEXT NOT NULL,
    id_prefix    TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    fields       TEXT NOT NULL, -- JSON array of Field
    created_by   TEXT NOT NULL, -- e.g. 'system', 'apps/family-recipes', 'people/alex'
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);
```

### `app_collection_bindings` Table
Decouples app-local collection names from household collections and supports mixed-version devices:

```sql
CREATE TABLE IF NOT EXISTS app_collection_bindings (
    id                 TEXT PRIMARY KEY,
    app_id             TEXT NOT NULL,
    app_collection     TEXT NOT NULL,
    schema_version     INTEGER NOT NULL DEFAULT 1,
    target_collection  TEXT NOT NULL,
    filter             TEXT,          -- optional CEL filter scoping visible rows (e.g. list == "Chores")
    defaults           TEXT NOT NULL DEFAULT '{}', -- JSON fields applied on create
    field_map          TEXT NOT NULL DEFAULT '{}', -- JSON { app_field: target_field_or_ext_path }
    create_time        TEXT NOT NULL,
    update_time        TEXT NOT NULL,
    UNIQUE (app_id, app_collection, schema_version)
);
```

### `app_schemas` Table
Tracks each app's declared schema versions for diffing and evolution:

```sql
CREATE TABLE IF NOT EXISTS app_schemas (
    app_id          TEXT NOT NULL,
    schema_version  INTEGER NOT NULL,
    collections     TEXT NOT NULL, -- JSON array of CollectionSpec
    create_time     TEXT NOT NULL,
    PRIMARY KEY (app_id, schema_version)
);
```

---

## 4. Binding Resolution & API-Boundary Translation

When a request arrives from `Principal::App { id: app_id, .. }` targeting `/v1/{app_collection}` (or `/v1/{app_collection}/{record_id}` or `/v1/changes`):

1. **Resolve binding:** Look up `(app_id, app_collection)` for the app's requested `X-Homestead-Schema-Version` header (or latest active `schema_version` for that app).
   - If no binding exists and the app holds a scope for `{app_collection}` directly on a household collection (e.g. `people:read` or a direct shared collection), pass through directly.
2. **Translate reads (`GET`, `LIST`, `/v1/changes`):**
   - Rewrite incoming `filter` and `order_by` identifiers through `field_map` (`app_field -> target_field`).
   - Combine incoming `filter` with the binding's scoping `filter` (ANDed).
   - Project each returned record through the inverse `field_map` (`target_field -> app_field`, plus `ext.<app>.<k> -> <k>`), preserving `id`, `etag`, `owner`, `create_time`, `update_time`, and rewriting `path` to `{app_collection}/{id}`.
3. **Translate writes (`POST`, `PATCH`, `DELETE`, `:undelete`):**
   - Map incoming fields through `field_map` (`app_field -> target_field`).
   - Any field declared in the app's schema that is not mapped to a top-level field on `target_collection` automatically writes to `ext.<app_namespace>.<field>`.
   - On `POST` (create), apply `defaults` if not already set.
   - Validate against `target_collection`'s live schema and write through `Store` (so `changes`, ETags, revisions, and triggers work identically!).
4. **Translate `/v1/changes` (offline native sync):**
   - Filter feed entries to records matching the binding's scoping `filter` (emitting `remove` if a record leaves the filter scope!).
   - Project each change payload back into `{app_collection}`'s shape so `homestead-client`'s SQLite cache and merge logic work transparently.

---

## 5. Native Sign-In Schema Handshake (No Website Required)

1. In `homestead-client`, `AppConfig` includes `schema_version: u32` and `collections: Vec<CollectionSpec>` (serialized as JSON).
2. During OAuth dynamic registration (`POST /oauth/register`), the native client sends:
   ```json
   {
     "client_name": "GroceryGo",
     "redirect_uris": ["app.grocerygo:/oauth"],
     "scopes": ["grocery_items:write"],
     "schema_version": 1,
     "collections": [ ... ]
   }
   ```
   *(Published `client_id` HTTPS documents remain optionally supported for verified publisher badges, and can also carry `collections`, but are never required.)*
3. When a household member authorizes the app, `app_approvals` stores the requested `collections` alongside `scopes`.
4. The Steward runs overlap detection comparing the app's `collections` against existing household `collections` (field names, kinds, descriptions, and optional LLM assist when Steward model is enabled).
5. In the admin approval UI (`#/apps`), the admin sees:
   - Each collection the app wants to create or use.
   - Any detected overlap with an existing collection, with a 1-click choice: **Share with `<existing>`** (with previewed field map) or **Keep separate**.
   - Approving provisions the target collection(s) and creates the `app_collection_bindings` atomically.

---

## 6. Two-Tier Schema Evolution

When an app upgrades (bundled `apps:install` or native `POST /v1/apps/{id}:syncSchema`):

- **Tier 1 — Additive / backwards-compatible:**
  - Adding a new optional field (`required: false`)
  - Adding new `enum` values
  - Relaxing `required: true` → `required: false`
  - Updating a field `description`
  - Adding a new collection that does not collide with an existing household collection
  - **Action:** Auto-applied immediately to the target collection & new `app_schemas` row, logged in `auth_events`. Existing v1 devices continue working untouched.
- **Tier 2 — Breaking:**
  - Changing a field's `kind` (e.g. `string` → `number`)
  - Removing or renaming a field referenced by active bindings or bridges
  - Adding a new `required: true` field
  - Adding a new collection whose name/shape overlaps an existing household collection
  - **Action:** Returns `state: "pending_proposal"` and creates a `Proposal` (type `schema_migration`) with the structured diff so an admin/agent can review and approve a compatibility mapping or migration. Old v1 devices remain functional on their v1 binding while v2 awaits approval or runs through a v2 mapping.

---

## 7. Unified App Client Library Contract

### Bundled Web SDK (`/_homestead/sdk.js`, `/_homestead/homestead.d.ts`, `/_homestead/ui.css`)
- **Connection & context:** `connect(options?)`, `hs.me()`, `hs.info()`, `hs.types()`, `hs.hub`
- **Records:** `hs.records.{list, listAll, get, create, update, delete, undelete, revisions, watch}`
  - `watch(collection, onChange, options?)`: long-polls `/v1/changes` with automatic reconnect/backoff and returns an `unsubscribe()` function.
- **Files / Blobs:** `hs.blobs.{get, url, upload, download, delete}`
- **App state:** `hs.state.{get, update}`
- **Handlers:** `hs.handlers.run(id, input)` (keeping `hs.runHandler` as an alias)
- **Surfaces & notifications (permission-gated):** `hs.surfaces.{publish, get}`, `hs.notify(people, message, opts)`
- **Guest share mode:** `hs.share.{id, content, respond}`
- **Dynamic TypeScript definitions:** `GET /_homestead/homestead.d.ts` generates exact interfaces for the app's bound collections (and `people`) directly from the live schema registry.
- **Optional shared UI kit:** `GET /_homestead/ui.css` provides Homestead CSS tokens and responsive primitives (`.hs-page`, `.hs-card`, `.hs-btn`, `.hs-btn-primary`, `.hs-field`, `.hs-list`, `.hs-empty`).

### Native Client Library (`clients/homestead-client`, UniFFI for Swift & Kotlin)
- `AppConfig` accepts `schema_version: u32` and `collections_json: String` (sent during `start_sign_in` registration; no website needed).
- `Homestead::sync_schema()` sends updated schemas automatically when an App Store update changes `collections_json` and attaches `X-Homestead-Schema-Version` on API calls.
- Full feature parity: `upload_blob`, `download_blob`, `get_state`, `update_state`, `run_handler`, plus Home Wi-Fi `.local` HTTP support in `homestead_address()`.

---

## 8. Implementation Plan

Broken into 9 sequential tasks in [`docs/tasks/`](./tasks/README.md). Every task has explicit file targets, acceptance criteria, and automated tests.

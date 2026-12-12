# App-Defined Schemas & the Offline-First Web SDK

Status: Implemented.

## 1. Core Principles

1. **Homestead only owns platform primitives.**
   - Built-in record collection: **`people`** (identity, roles, passkeys, invites, sharing).
   - Built-in file storage: **`blobs`** (content-addressed files with `blobs:inspect`).
   - **No built-in domain types and no starter schema templates.** Documents, groceries, receipts, recipes, and everything else are defined by the apps that use them.
2. **Apps declare `collections` directly in `manifest.json`.**
   - When an app is installed (`POST /v1/apps:install`), the hub registers any new collections directly in SQLite (`collections` table).
   - If a declared collection already exists, compatible optional fields and new enum values are merged additively so multiple apps can share a collection cleanly (for example, `recipes` and `grocery-list` sharing `grocery_items`).
   - App-specific annotations on another app's collection live under `ext.<app_namespace>`, keeping top-level fields clean and conflict-free.
3. **Offline-first Web SDK + live sync.**
   - Bundled web apps import `/_homestead/sdk.js` (and register a service worker via `registerServiceWorker()`), caching reads locally in IndexedDB and queueing offline mutations when a phone loses signal (such as inside a grocery store), then replaying and syncing via `/v1/changes` when back online.

---

## 2. Schema Format (`manifest.json`)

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
- `object` (`fields: Field[]` — structured nested objects validated recursively)

### Identifier Rules (AEP-122)
- Collection `name`: lowercase ASCII, starts with a letter, `[a-z0-9_]`, max 48 chars. Reserved names (`people`, `blobs`, `apps`, `invites`, `sessions`, `shares`, `sandboxes`, `backups`, `changes`, `types`, `examples`, `homestead`, `oauth`, `auth-events`, `access-log`, `agent-connections`, `oauth-requests`) cannot be declared.
- `id_prefix`: optional 2 lowercase letters; defaults to first 2 letters of `name`.

---

## 3. Storage Model (SQLite)

Collections are persisted dynamically in the `collections` table:

```sql
CREATE TABLE IF NOT EXISTS collections (
    name         TEXT PRIMARY KEY,
    type_name    TEXT NOT NULL,
    id_prefix    TEXT NOT NULL,
    description  TEXT NOT NULL DEFAULT '',
    fields       TEXT NOT NULL, -- JSON array of Field
    created_by   TEXT NOT NULL, -- e.g. 'system', 'apps/recipes', 'people/alex'
    create_time  TEXT NOT NULL,
    update_time  TEXT NOT NULL
);
```

When an app upgrades:
- **Additive changes** (new optional field, new enum value, relaxing `required`, updated description, new collection) merge automatically on install (`POST /v1/apps:install`).
- Existing records remain valid and accessible through `Store` with full revision history and FTS5 indexing.

---

## 4. Bundled Web SDK (`/_homestead/sdk.js`, `/_homestead/homestead.d.ts`, `/_homestead/ui.css`)

Every app origin serves the matched SDK, dynamic TypeScript types, and UI kit:

- **Connection & context:** `connect(options?)`, `hs.me()`, `hs.info()`, `hs.types()`, `hs.hub`
- **Offline mode & service worker:**
  - `connect({ offline: true })` (or default offline cache support) stores records in IndexedDB, queues offline creates/updates/deletes, replays them with conflict handling when reconnected, and exposes `hs.offline.{status, onStatus, syncNow, pendingCount}`.
  - `registerServiceWorker()` registers the app's offline shell cache (`/_homestead/sw.js`).
- **Records:** `hs.records.{list, listAll, get, create, update, delete, undelete, revisions, watch}`
  - `watch(collection, onChange, options?)`: long-polls `/v1/changes` with automatic reconnect/backoff and returns an `unsubscribe()` function.
- **Files / Blobs:** `hs.blobs.{get, inspect, url, upload, download, downloadText, delete}`
- **App state:** `hs.state.{get, update}`
- **Handlers:** `hs.handlers.run(id, input)` (alias `hs.runHandler`)
- **In-app AI:** `hs.ai.{available, capabilities, generate, stream, classify, extract}`
- **Surfaces:** `hs.surfaces.{publish, get}`
- **Guest share mode:** `hs.share.{id, content, respond}`
- **Dynamic TypeScript definitions:** `GET /_homestead/homestead.d.ts` (and `GET /v1/types:typescript`) generates exact TypeScript interfaces from the live `collections` table.
- **Zero-build React + shadcn/ui runtime:** Write `.tsx` / `.ts` files directly in your bundle; the hub compiles them on the fly in Rust (OXC) and resolves bare imports for `react`, `react-dom/client`, `@homestead/ui`, `lucide-react`, and `@homestead/sdk`.
- **Optional vanilla UI kit:** `GET /_homestead/ui.css` provides Homestead CSS tokens and responsive primitives (`.hs-page`, `.hs-card`, `.hs-btn`, `.hs-btn-primary`, `.hs-field`, `.hs-list`, `.hs-empty`).

# Task 03: Runtime Binding Translation & Sync Feed Projection

Status: Pending
Depends on: [Task 02](./02-app-schema-manifest-and-bindings.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#4-binding-resolution--api-boundary-translation)

## Goal
Make `app_collection_bindings` work transparently across **every** record endpoint (`LIST`, `GET`, `POST`, `PATCH`, `DELETE`, `:undelete`, `/revisions`), handler host calls (`homestead.records.*`), and the `/v1/changes` offline sync feed—so an app (especially a compiled native mobile app) reads, filters, writes, patches, and syncs its own declared schema while the Homestead stores unified records in the target household collection.

## Why
This is the core runtime mechanism that lets compiled native iOS/Android apps mesh seamlessly with other apps on your Homestead without changing a single line of mobile app code.

## Changes Required

### 1. `crates/core/src/bindings.rs` (Pure Translation Engine)
Implement deterministic, thoroughly unit-tested translation helpers:
- `translate_write_body(binding, app_namespace, body, is_create) -> Result<Value>`:
  - Maps each top-level key in `body` using `binding.field_map`:
    - Mapped to `"target_field"` → sets `out["target_field"]`.
    - Mapped to `"ext.<ns>.<k>"` → sets `out["ext"][ns][k]`.
    - Unmapped field that exists in the app's declared schema (or non-reserved) → spills into `out["ext"][app_namespace][field]` when `target_collection` doesn't have that top-level field (if `field_map` is identity/empty and target has the field, maps 1:1).
  - On `is_create`: applies `binding.defaults` for any missing keys.
  - Preserves `Null` values in JSON Merge Patch (`PATCH`) so deleting an optional field propagates properly!
- `project_record(binding, app_namespace, record: Resource) -> Resource`:
  - Rewrites `record.collection = binding.app_collection`, `record.path = "{app_collection}/{id}"`.
  - Projects `record.data` through the inverse of `field_map` (and lifts `ext.<app_namespace>.*` back to top-level app fields when mapped or declared in the app's schema).
  - Keeps `id`, `owner`, `create_time`, `update_time`, `delete_time`, `etag` intact so optimistic locking (`If-Match`) and offline sync work identically!
- `translate_filter(binding, app_filter: Option<&str>) -> Result<Option<String>>`:
  - Rewrites field identifiers in the incoming CEL filter through `field_map` (e.g. `completed == false` → `done == false`, `points > 5` → `ext.chorely.points > 5`).
  - Combines with `binding.filter` using `(<binding.filter>) && (<app_filter>)` when both are present.
- `translate_order_by(binding, order_by: Option<&str>) -> Option<String>`:
  - Rewrites comma-separated field names (preserving `-` descending prefix) through `field_map`.
- `record_matches_binding(binding, record: &Resource) -> bool`:
  - Evaluates `binding.filter` (if set) against a record so `GET`, `PATCH`, `DELETE`, and `/v1/changes` never leak records outside the binding's scope (e.g., if Chorely is bound to `tasks` with `filter: 'list == "Chores"'`, Chorely never sees `list == "Groceries"`!).

### 2. `crates/hub/src/lib.rs` (Record API Handlers)
- Read optional `X-Homestead-Schema-Version` request header (parses as `Option<u32>`).
- For `Principal::App { id, .. }` on `list`, `create`, `get_one`, `update`, `delete_one`, `custom_method` (`:undelete`), and `list_revisions`:
  - Resolve binding via `hub.store.resolve_binding(id, &collection, schema_ver)?`.
  - Check app scope permission on `app_collection` (or `target_collection` if direct).
  - Apply `translate_filter`, `translate_order_by`, `translate_write_body`, `record_matches_binding`, and `project_record`.
  - If `GET`/`PATCH`/`DELETE` targets a record in `target_collection` that fails `record_matches_binding`, return `404 NotFound` (no existence leak).

### 3. `crates/hub/src/sync.rs` (`/v1/changes` Sync Feed)
- When `Principal::App { id, .. }` calls `GET /v1/changes`:
  - Look up all active bindings for `(id, schema_ver)`.
  - For each change entry in `target_collection`:
    - If a binding matches `target_collection`:
      - If the record matches `binding.filter` and is not deleted → emit projected record under `binding.app_collection`!
      - If the record was deleted OR previously matched / no longer matches `binding.filter` → emit `{"op": "remove", "path": "{app_collection}/{record_id}"}` so `homestead-client` removes it from its local SQLite cache!

### 4. `crates/hub/src/runtime.rs` (Handler Host Calls)
- Apply the same binding resolution to `homestead.records.{list,get,create,update,delete}` inside sandboxed JS handlers, and match `triggers` on `target_collection` (filtering by `binding.filter` and delivering projected records to the handler!).

## Acceptance Criteria
- App A (owning `tasks { title, done, list }`) and App B (speaking `chores { label, completed, points }` bound to `tasks` with `filter: 'list == "Chores"'`, `defaults: { list: "Chores" }`, `field_map: { label: "title", completed: "done", points: "ext.app_b.points" }`):
  - App B creates `{ label: "Mow lawn", completed: false, points: 10 }` → App A sees `tasks` record `{ title: "Mow lawn", done: false, list: "Chores", ext: { app_b: { points: 10 } } }`.
  - App A updates `done: true` → App B's `GET /v1/chores?filter=completed==true` AND `GET /v1/changes` immediately see `{ label: "Mow lawn", completed: true, points: 10 }`.
  - App A's `list: "Groceries"` records are completely invisible to App B (404 on direct GET, omitted from LIST and `/v1/changes`).
  - ETag `If-Match` conflict detection works across both apps on the same underlying record.

## Tests
- Unit tests in `crates/core/src/bindings.rs` covering write translation, merge-patch null deletion, projection, CEL filter rewriting, `order_by` rewriting, and `ext` spillover.
- End-to-end integration tests in `crates/hub/tests/api.rs` exercising two apps sharing one household collection via a declarative binding across CRUD, CEL filters, ETags, handlers, and `/v1/changes`.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

# Task 01: Dynamic Collection Registry

Status: Pending
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#2-schema-format)

## Goal
Replace Homestead's hardcoded domain types (`photos`, `events`, `receipts`, `transactions`, `places`, `tasks`, `documents`) with a SQLite-backed dynamic collection registry inside `homestead-core`, leaving **`people`** as the sole built-in record collection (plus **`blobs`** for files).

## Why
Homestead should not dictate domain schemas—apps define their own schemas freely and register them on the Homestead. Removing built-in domain types and starter templates ensures every collection (except `people`) goes through the exact same dynamic schema path.

## Changes Required

### 1. `crates/core/src/schema.rs`
- Convert `Collection`, `Field`, and `Kind` from `&'static str` / `&'static [&'static str]` to owned `String` / `Vec<String>` with both `Serialize` and `Deserialize`.
- Add `description: String` (`#[serde(default)]`) to `Collection` and `Field`.
- Add `Kind::Object { fields: Vec<Field> }` for rich nested structured fields (recursively validated in `Collection::validate`).
- Add `validate_collection_spec(&Collection) -> Result<()>`:
  - Validates `name` (lowercase ASCII, starts with letter, `[a-z0-9_]`, 1..=48 chars, not a reserved system/API name).
  - Validates `id_prefix` (2 lowercase letters; auto-derived from first 2 letters of `name` if empty).
  - Validates field names (no duplicates, no reserved record envelope fields like `path`, `id`, `owner`, `create_time`, `update_time`, `delete_time`, `etag`, `ext`).
- Keep `people_collection() -> Collection` as the single built-in record collection (platform primitive).
- Keep a small `SCHEMA` DDL for the `collections` SQLite table:
  ```sql
  CREATE TABLE IF NOT EXISTS collections (
      name         TEXT PRIMARY KEY,
      type_name    TEXT NOT NULL,
      id_prefix    TEXT NOT NULL,
      description  TEXT NOT NULL DEFAULT '',
      fields       TEXT NOT NULL,
      created_by   TEXT NOT NULL,
      create_time  TEXT NOT NULL,
      update_time  TEXT NOT NULL
  );
  ```

### 2. `crates/core/src/store.rs`
- Run `schema::SCHEMA` during `Store::open` / `open_in_memory` and ensure `people` is always present in `collections` (or returned alongside stored collections).
- Add `Store` methods:
  - `pub fn collections(&self) -> Result<Vec<Collection>>` (always includes `people` plus all registered collections, ordered consistently).
  - `pub fn collection(&self, name: &str) -> Result<Collection>` (replaces global `schema::collection(name)` everywhere!).
  - `pub fn register_collection(&self, spec: &Collection, actor: &str) -> Result<Collection>` (validates spec, checks referenced collections exist or are `"people"`/`"blobs"`, inserts into `collections`).
  - `pub fn update_collection(&self, spec: &Collection, actor: &str) -> Result<Collection>` (updates fields/description for schema evolution).
  - `pub fn delete_collection(&self, name: &str) -> Result<()>` (refuses deleting `"people"` or collections with live records unless forced).
- Update all `Store` record operations (`create`, `get`, `list`, `update`, `delete`, `undelete`, `revisions`, `export_app_data`, `uninstall_app`) to resolve schemas via `self.collection(name)?` instead of static `schema::collection(name)?`.
- Include the `collections` table in encrypted backups and restores (`crates/core/src/backup.rs`) so restoring a Homestead restores all app-defined schemas too!

### 3. Update Core & Hub Callsites
- `crates/core/src/auth.rs`: scope validation validates against `Store::collection` (or valid collection identifier format for scopes requested alongside a schema declaration).
- `crates/core/src/proposal.rs`: resolve collection schemas via `self.collection(...)`.
- `crates/core/src/oauth.rs` & `crates/core/src/connect.rs`: resolve collection schemas via `self.collection(...)`.
- `crates/core/src/seed.rs`: update sandbox seeding to seed registered collections cleanly (and provide a test helper in tests that registers whatever collections a test uses—no built-in domain types in production!).
- `crates/hub/src/lib.rs`: `GET /v1/types` returns `hub.store.collections()?` instead of static `collections()`. Add `POST /v1/types` (admin-only) so admins/tests/agents can register a collection directly if needed.
- `crates/hub/src/auth.rs`: `GET /v1/homestead/stats` iterates `hub.store.collections()?`.
- `crates/hub/src/mcp.rs`: `core_types` / `types` resource returns `hub.store.collections()?`.

## Acceptance Criteria
- Fresh Homestead (`Store::open_in_memory()`) starts with **only** `people` in `store.collections()` (plus `blobs` for files).
- Registering a custom collection (including nested `object` and `array` fields and `reference` to `people`/`blobs`/another collection) immediately enables full CRUD, CEL filtering, ETags, revisions, `/v1/changes`, and backup/restore for that collection.
- Existing tests updated to register the collections they test (or install an app that declares them); all existing behaviors for `people`, auth, backups, proposals, and sync remain green.

## Tests
- Unit tests in `crates/core/src/schema.rs` & `crates/core/src/store.rs`:
  - Reserved collection names rejected (`people`, `blobs`, `apps`, `bindings`, etc.).
  - Nested `object` validation and normalization (including nested `timestamp` and `money`).
  - Dynamic collection survives backup & restore (`crates/core/src/backup.rs`).
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

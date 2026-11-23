# Task 02: App Schema Manifests & Binding Storage

Status: Pending
Depends on: [Task 01](./01-dynamic-collection-registry.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#3-storage-model-sqlite)

## Goal
Allow bundled apps to declare `schema_version` and `collections` in `manifest.json`, and introduce the `app_collection_bindings` and `app_schemas` SQLite tables so app-local collection names are cleanly decoupled from household-owned collections.

## Why
Every app should speak its own declared collection names (e.g. `recipes`) without worrying about naming collisions with other apps. Storing explicit `(app_id, app_collection, schema_version) -> (target_collection, filter, defaults, field_map)` bindings gives Homestead both zero collisions and single-source-of-truth meshing.

## Changes Required

### 1. `crates/core/src/app.rs`
- Extend `Manifest`:
  ```rust
  #[serde(default = "default_schema_version")]
  pub schema_version: u32, // defaults to 1
  #[serde(default)]
  pub collections: Vec<schema::Collection>,
  ```
- Update manifest validation (`Manifest::validate`):
  - Validate every declared `Collection` via `schema::validate_collection_spec`.
  - Allow `permissions` and `handlers[].triggers[].collection` to reference collections declared in `manifest.collections`, `"people"`, `"blobs"`, `"notifications"`, or collections already registered on the Homestead.
  - Validate `reference` targets point to `"people"`, `"blobs"`, another collection in `manifest.collections`, or an existing household collection.
- Update `preview_install`:
  - Report new collections the app will create vs existing household collections with matching/overlapping names (for admin visibility before clicking Install).

### 2. `crates/core/src/bindings.rs` (new module, exported from `homestead-core`)
- SQLite DDL for `app_collection_bindings` and `app_schemas` (see design doc section 3).
- Structs:
  - `Binding`: `id`, `path` (`bindings/{id}`), `app_id`, `app_collection`, `schema_version`, `target_collection`, `filter: Option<String>`, `defaults: Map<String, Value>`, `field_map: BTreeMap<String, String>`, `create_time`, `update_time`.
  - `NewBinding` input struct.
  - `AppSchemaRecord`: `app_id`, `schema_version`, `collections: Vec<Collection>`, `create_time`.
- `Store` methods:
  - `save_app_schema(&self, app_id: &str, schema_version: u32, collections: &[Collection]) -> Result<()>`
  - `app_schema(&self, app_id: &str, version: Option<u32>) -> Result<Option<AppSchemaRecord>>`
  - `upsert_binding(&self, b: NewBinding) -> Result<Binding>` (validates `target_collection` exists, validates `filter` via CEL parser if present, validates every `field_map` target is either a top-level field on `target_collection` or `ext.<namespace>.<key>`).
  - `resolve_binding(&self, app_id: &str, app_collection: &str, schema_version: Option<u32>) -> Result<Option<Binding>>`
  - `bindings(&self, app_id: Option<&str>, target_collection: Option<&str>) -> Result<Vec<Binding>>`
  - `delete_binding(&self, id: &str) -> Result<()>`
  - `provision_app_collections(&self, app_id: &str, schema_version: u32, collections: &[Collection], resolutions: &HashMap<String, CollectionResolution>, actor: &str) -> Result<Vec<Binding>>`:
    - `CollectionResolution::CreateDefault` (creates `<name>` if free, or `<app_id>_<name>` if taken, and creates identity binding)
    - `CollectionResolution::BindExisting { target_collection, filter, defaults, field_map }` (binds onto an existing household collection!)
    - `CollectionResolution::CreateSeparate { target_name }` (creates a distinct household collection and binds `(app_id, app_collection) -> target_name`)
- Include `app_collection_bindings` and `app_schemas` in `crates/core/src/backup.rs` backup/restore!

### 3. `crates/core/src/app.rs` (`install_app` & `uninstall_app`)
- On `install_app`, accept optional `resolutions` map, persist `app_schemas`, and call `provision_app_collections` inside the install flow.
- On `uninstall_app`, remove the app's bindings & `app_schemas`, while **preserving household-owned collections and their records** (only stripping `ext.<app>` if `data == "delete"`).

### 4. `crates/hub/src/auth.rs`
- `POST /v1/apps:install` accepts optional `collection_resolutions` in the JSON body and passes them to `install_app`.
- `GET /v1/bindings` (admins, optional `?app=&collection=`), `POST /v1/bindings` (admins), `DELETE /v1/bindings/{id}` (admins).

## Acceptance Criteria
- Installing two different apps that both declare a `recipes` collection succeeds with zero collision: App 1 binds to `recipes`; App 2 either binds to `recipes` with a `field_map` or binds to `app2_recipes` while still addressing its own collection as `recipes`.
- Uninstalling an app cleans up its bindings without destroying household records.
- Bindings and `app_schemas` round-trip through encrypted backup & restore.

## Tests
- Core unit tests in `crates/core/src/bindings.rs` for provisioning, collision handling, invalid CEL/field_map rejection, and uninstall cleanup.
- Hub API tests in `crates/hub/tests/api.rs` for `POST /v1/apps:install` with `collections`, `GET/POST/DELETE /v1/bindings`, and collision resolution.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

# Task 08: Native Client (`homestead-client`) Schema Handshake & Parity

Status: Pending
Depends on: [Task 04](./04-native-signin-schema-handshake.md), [Task 05](./05-two-tier-schema-evolution.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#7-unified-app-client-library-contract)

## Goal
Bring the Rust/UniFFI native client library (`clients/homestead-client`, used by Swift/iOS and Kotlin/Android apps) up to full parity with the new architecture:
1. Declare app schemas directly in `AppConfig` during the sign-in handshake (no website required).
2. Automatically run two-tier schema evolution (`sync_schema`) and send `X-Homestead-Schema-Version` on requests.
3. Add missing Homestead features: blob upload/download, app `state`, `run_handler`, and Home Wi-Fi `.local` address support.

## Why
Native mobile apps are first-class citizens in Homestead. Indie iOS/Android developers should only need to configure `AppConfig` with their schema and call `homestead-client`—getting OAuth sign-in, schema meshing, offline SQLite sync, mixed-version evolution, blobs, and Home Wi-Fi connectivity for free.

## Changes Required

### 1. `clients/homestead-client/src/lib.rs` & `signin.rs`
- Extend `AppConfig`:
  ```rust
  pub schema_version: u32,       // e.g. 1
  pub collections_json: String,  // JSON array of Collection specs (empty "[]" if none)
  ```
- Update `signin::start`:
  - Send `schema_version` and parsed `collections` inside the `POST /oauth/register` payload when registering dynamically (so zero web hosting is needed!).
- Update `homestead_address(input: String)`:
  - Allow plain `http://` for `.local` Home Wi-Fi hosts (`host_only.ends_with(".local")`) as well as `localhost` and `127.0.0.1`!
  - Strip trailing slashes cleanly while preserving ports (e.g. `http://ellis-homestead.local:8787`).

### 2. Automatic Schema Evolution (`sync_schema` & `X-Homestead-Schema-Version`)
- In `http.rs`: attach `X-Homestead-Schema-Version: <config.schema_version>` header on API requests when `schema_version > 0`.
- Add `Homestead::sync_schema(&self) -> Result<SchemaSyncResult>`:
  - Calls `POST /v1/apps/{app_id}:syncSchema` with `{ schema_version, collections }` whenever the locally stored `synced_schema_hash` differs from the current `AppConfig.collections_json`.
  - Returns `SchemaSyncResult { status: "unchanged" | "applied" | "pending_approval", proposal: Option<String> }`.
  - Invoked automatically at the start of `Homestead::sync()` when `collections_json` has changed (e.g. after an App Store update!).

### 3. Feature Parity on `Homestead` (UniFFI-exported)
- **Blobs:**
  - `pub fn upload_blob(&self, data: Vec<u8>, content_type: String) -> Result<BlobInfo>` (`POST /v1/blobs`)
  - `pub fn download_blob(&self, path: String) -> Result<Vec<u8>>` (`GET /v1/{path}:download`)
  - `pub fn delete_blob(&self, path: String) -> Result<()>` (`DELETE /v1/{path}`)
- **App State:**
  - `pub fn get_state(&self) -> Result<String>` (`GET /v1/apps/{app_id}/state`, returns JSON string)
  - `pub fn update_state(&self, patch_json: String) -> Result<String>` (`PATCH /v1/apps/{app_id}/state`)
- **Handlers:**
  - `pub fn run_handler(&self, handler: String, input_json: Option<String>) -> Result<String>` (`POST /v1/apps/{app_id}:runHandler`)

### 4. Swift & Kotlin Wrapper Updates (`clients/swift/`, `clients/kotlin/`)
- Update any thin ergonomic wrappers/examples in `clients/swift/` and `clients/kotlin/` to match the updated `AppConfig` and new methods (and ensure `clients/build-bindings.sh` remains accurate).

## Acceptance Criteria
- An indie native app using `homestead-client` with `client_id: ""` (no website!) declares a `grocery_items` schema in `AppConfig`, signs in, gets approved (mapped onto an existing household collection OR separate), syncs offline via SQLite, uploads/downloads a photo blob, reads/writes app state, and smoothly evolves to `schema_version: 2` when an optional field is added!
- `homestead_address("http://ellis-homestead.local:8787")` preserves `http://ellis-homestead.local:8787`.

## Tests
- Expand `clients/homestead-client/tests/flow.rs`:
  - Full native flow with schema declared in `AppConfig` (no website), admin approval with a field-mapped binding to an existing collection, offline create/update/sync, blob upload/download, state get/update, and `sync_schema` v1 → v2 additive auto-evolution.
  - Unit tests for `homestead_address` with `.local` Home Wi-Fi URLs.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

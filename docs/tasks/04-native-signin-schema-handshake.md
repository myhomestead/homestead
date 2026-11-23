# Task 04: Native Sign-In Schema Handshake & Overlap Approval

Status: Pending
Depends on: [Task 03](./03-runtime-binding-translation.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#5-native-sign-in-schema-handshake-no-website-required)

## Goal
Let native mobile and external apps declare their data schemas directly inside the **OAuth registration / sign-in handshake** (requiring **no external website**), and surface detected schema overlaps on the Admin Approval screen so a non-technical admin can choose **Share with `<existing>`** or **Keep separate** in one click.

## Why
Indie iOS/Android developers shouldn't need to host a website just to tell a family's Homestead what data their app stores. Declaring schemas during sign-in makes every native app self-contained and lets Homestead mesh schemas right when the app is approved for the family.

## Changes Required

### 1. `crates/core/src/oauth.rs` & `crates/core/src/connect.rs`
- Extend OAuth client registration (`oauth_clients` table + `register_client`) to accept optional `schema_version: u32` (default `1`) and `collections: Vec<schema::Collection>` (validated via `schema::validate_collection_spec`).
- Extend `app_approvals` table to store `schema_version` and `collections` (JSON) alongside `scopes` and `extensions`.
- Keep optional HTTPS `ClientDocument` support for verified publisher badges, allowing `homestead.collections` there too, while making dynamic sign-in registration a first-class path with full schema support (no website required).
- Update `check_app_scopes` so requested scopes (`<coll>:read|write|extend`) are valid whenever `<coll>` is in the app's declared `collections`, `"people"`, `"blobs"`, `"notifications"`, or already registered on the Homestead.

### 2. Overlap Detection Helper (`crates/core/src/bindings.rs` or `crates/core/src/steward.rs`)
- Implement `suggest_overlaps(store: &Store, app_id: &str, declared: &[Collection]) -> Result<Vec<OverlapSuggestion>>`:
  - Compares each declared collection against existing household collections (skipping `people`).
  - Scores similarity by:
    - Exact or near-exact collection/type name match (`recipes` vs `recipes`, `chores` vs `tasks`).
    - Field-name & field-kind overlap (`title`/`name`/`label`, `done`/`completed`/`checked`, `due_time`, `amount`/`total`, `photo`/`blob`, etc.) + field descriptions.
  - Produces a suggested `field_map` (mapping matching app fields to target fields and leftover fields to `ext.<app>.<field>`) and a plain-language summary for the admin.

### 3. `crates/hub/src/oauth.rs` & `crates/hub/src/appclients.rs`
- `POST /oauth/register`: parse optional `schema_version` and `collections` from JSON body, validate them, and persist on the registered client.
- `GET /oauth/authorize` & `POST /v1/oauth-requests/{id}:approve`:
  - Carry the client's `schema_version` and `collections` into `app_approvals`.
  - When an admin approves inline (or later via `POST /v1/app-approvals/{key}:approve`), accept optional `collection_resolutions` in the request body (defaulting to `CreateDefault` for non-overlapping collections).
  - Provision collections + create `app_collection_bindings` + save `app_schemas` atomically upon approval!
- `GET /v1/app-approvals`: include `schema_version`, `collections`, and computed `overlap_suggestions` on pending approvals!

### 4. Console UI (`crates/hub/console/app.js`)
- In `connectAppView` (for admins connecting directly) and `appsView` (**Waiting for you** pending approvals card):
  - List the collections the app defines (name + plain-English description/fields).
  - Whenever `overlap_suggestions` contains a match for a collection, render a clean two-option radio choice:
    - **Share with `<existing collection>`** *(shows plain-language field mapping summary)*
    - **Keep separate** *(creates its own collection)*
  - Send the admin's `collection_resolutions` on `:approve`.

## Acceptance Criteria
- A native app with **no website** registers via `POST /oauth/register` with `collections: [...]`, completes OAuth PKCE sign-in, and has its schema queued for admin approval.
- When an overlapping collection already exists, `GET /v1/app-approvals` returns an `overlap_suggestion` with a ready-to-use `field_map`.
- Admin approving with **Share** creates the binding so the native app immediately reads/writes the shared household collection; approving with **Keep separate** provisions an isolated collection bound to the app's local name.

## Tests
- Unit tests for `suggest_overlaps` (exact name match, synonym field match, non-overlapping domain).
- Integration tests in `crates/hub/tests/api.rs`:
  - Full OAuth dynamic registration with `collections` → member connect → admin approve (both **Share** and **Keep separate** paths) → verify native token reads/writes transparently.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

# Task 05: Two-Tier Schema Evolution (Additive Auto / Breaking Proposal)

Status: Pending
Depends on: [Task 03](./03-runtime-binding-translation.md), [Task 04](./04-native-signin-schema-handshake.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md#6-two-tier-schema-evolution)

## Goal
Implement two-tier schema evolution so apps (especially auto-updating native iOS/Android apps) evolve cleanly without breaking family members:
- **Tier 1 (Additive / backwards-compatible):** auto-applied seamlessly with audit logging.
- **Tier 2 (Breaking):** held in a Proposal with versioned binding compatibility so mixed v1/v2 family devices keep working during the transition.

## Why
Native mobile apps auto-update overnight via the App Store/Play Store, and different family devices update on different days. Blocking harmless optional fields ruins UX; blindly accepting breaking changes corrupts data and breaks active mappings/bridges.

## Changes Required

### 1. Schema Diff & Classifier (`crates/core/src/bindings.rs`)
- Implement `classify_schema_diff(old: &[Collection], new: &[Collection], existing_household: &[Collection]) -> SchemaDiff`:
  - Returns `SchemaDiff { tier: EvolutionTier, changes: Vec<SchemaChange> }` where `EvolutionTier` is `Unchanged | Additive | Breaking`.
  - **Additive changes:**
    - New optional field (`required == false`) added to an existing collection.
    - New enum value added to an existing `Kind::Enum`.
    - Existing field relaxed from `required: true` → `required: false`.
    - Field or collection `description` updated.
    - New collection added whose name does not collide with an existing household collection.
  - **Breaking changes:**
    - Any field's `Kind` changed (e.g. `string` → `number`), or enum value removed.
    - Existing field removed or renamed.
    - New `required: true` field added, or existing optional field tightened to `required: true`.
    - New collection added whose name collides with an existing household collection.

### 2. Proposal Support for Schema Migrations (`crates/core/src/proposal.rs`)
- Add a proposal operation (or payload type) `update_schema` / `upsert_binding` so a breaking schema evolution creates a standard Homestead Proposal that:
  - Shows a clear human-readable diff of the breaking changes.
  - Lets an admin or agent attach compatibility `bindings` (e.g. mapping v2's renamed field onto the existing household field, or migrating records while keeping v1 bindings alive for un-updated family devices).
  - Applies cleanly through `approve_proposal` and supports standard undo/audit logging!

### 3. `POST /v1/apps/{id}:syncSchema` (`crates/hub/src/auth.rs`)
- Callable by the app itself (`Principal::App { id, .. }` matching `{id}`) or an admin.
- Request body: `{ "schema_version": 2, "collections": [...] }`.
- Behavior:
  - Compares against the app's latest stored `app_schemas` version.
  - **`Unchanged`**: returns `{ "status": "unchanged", "schema_version": current }`.
  - **`Additive`**:
    - Merges additive field changes into the bound target collection(s) (or provisions brand-new non-colliding collections + identity bindings).
    - Clones/updates bindings for `new_version` (while keeping `old_version` bindings intact for un-updated devices!).
    - Saves `app_schemas` row and logs `schema.auto_evolve` in `auth_events`.
    - Returns `{ "status": "applied", "schema_version": new_version, "changes": [...] }`.
  - **`Breaking`**:
    - Saves pending proposal (`schema_migration`) if one isn't already open for `(app_id, schema_version)`.
    - Returns `{ "status": "pending_approval", "proposal": "proposals/{pid}", "changes": [...] }`.
- Also integrate `classify_schema_diff` into bundled app upgrades (`POST /v1/apps:previewInstall` and `POST /v1/apps:install`), clearly labeling additive vs breaking schema changes in the install preview!

### 4. Mixed-Version Request Handling
- Verify that when Device A sends `X-Homestead-Schema-Version: 1` and Device B sends `X-Homestead-Schema-Version: 2`, both resolve their respective binding in `app_collection_bindings` and read/write the same underlying household records cleanly!

## Acceptance Criteria
- Adding an optional field or enum value via `:syncSchema` auto-applies immediately with `200 OK` and `status: "applied"`.
- Changing a field's type or adding a required field via `:syncSchema` does **not** corrupt the collection; it returns `status: "pending_approval"` with a link to the created Proposal.
- Two devices running v1 and v2 of the same app concurrently read and write the same records cleanly via versioned bindings.

## Tests
- Unit tests in `crates/core/src/bindings.rs` for every additive and breaking diff case.
- Integration tests in `crates/hub/tests/api.rs` for `:syncSchema` (unchanged, additive auto-apply, breaking → proposal → approve with v2 binding, concurrent v1 + v2 device reads/writes).
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

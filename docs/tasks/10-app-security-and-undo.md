# Task 10: App Security Hardening & 1-Click Undo

Status: Pending
Depends on: [Task 02](./02-app-schema-manifest-and-bindings.md), [Task 06](./06-agent-meshing-and-bridges.md)
Design reference: [`docs/app-registry-and-security.md`](../app-registry-and-security.md#1-security-model-philosophy)

## Goal
Harden Homestead's app security model without introducing premature trust/verification badges:
1. Expand `steward::review` static analysis to catch browser navigation exfiltration, external URLs, dynamic code execution, and obfuscated bundles.
2. Add registry policy validation helper (`validate_for_registry`) blocking wildcard scopes and `people:write`.
3. Add 1-click **"Undo this app's changes"** (`POST /v1/apps/{id}:undoChanges`) using the append-only `changes` log so data vandalism or bugs inside an app's collection are cleanly reversible.
4. Make the bundled-vs-native runtime boundary explicit in plain language on install and approval screens.

## Why
Before inviting external apps via a GitHub registry, Homestead needs static detection of the channels CSP doesn't block (like top-level navigation leaks) and instant recovery from any buggy or malicious write.

## Changes Required

### 1. Expanded Static Security Scanner (`crates/core/src/steward.rs`)
Extend `steward::review(manifest, files)` with deterministic static checks on `.js`, `.mjs`, and `.html` files:
- **External URLs & navigation exfiltration:** flag `http://` or `https://` string literals (excluding standard XML/SVG namespaces like `http://www.w3.org/`), `window.open(`, `location.href =`, `location.assign(`, `location.replace(`, `document.location`, and `<meta http-equiv="refresh"`.
- **Dynamic code execution:** flag `eval(`, `new Function(`, and `Function(`.
- **Opaque/minified code heuristic:** flag `.js` files with very long lines (e.g. > 500 chars average line length or > 2,000 chars single line) or large base64-decoded eval patterns as a review warning (*"Contains minified or hard-to-read script code"*).
- **Bundle digest helper:** expose canonical `bundle_sha256(files: &Files) -> String` (deterministic SHA-256 over sorted `(path, bytes)` pairs, matching `homestead-core`'s existing bundle digest!).
- Add `validate_registry_policy(manifest: &Manifest) -> Result<()>` rejecting `*:*`, `*:read`, `*:write`, `people:write`, and reserved system scopes.

### 2. 1-Click Undo App Changes (`crates/core/src/store.rs` & `crates/hub/src/auth.rs`)
- Add `Store::undo_app_changes(&self, app_id: &str, since: Option<&str>, actor: &str) -> Result<UndoReport>`:
  - Queries `changes` where `actor = 'apps/{app_id}'` (and optionally `time >= since`), ordered newest-first.
  - For each affected `(collection, record_id)`:
    - Finds the latest `changes` snapshot for that record *before* the app's first change in the window:
      - If a prior snapshot existed → restores that record's `data` (and clears `delete_time` if the app deleted it) via `Store` so the restoration itself is audited in `changes`!
      - If the app created the record from scratch → soft-deletes it via `Store::delete`.
  - Returns `UndoReport { restored: usize, deleted: usize, records: Vec<String> }`.
- Expose `POST /v1/apps/{id}:undoChanges` (admins only, optional `{ "since": "<RFC3339>" }` and `{ "dry_run": true }` preview mode) in `crates/hub/src/auth.rs`.

### 3. Honest Runtime Boundary Copy (`crates/hub/console/app.js`)
- On bundled app install preview (`installCard`): show *"Runs privately inside your Homestead. Its server code has no internet access, and its pages are restricted to your Homestead."* alongside Steward review notes and new-permission upgrade warnings.
- On native app approval (`connectAppView` & `appsView`): show *"This phone app runs outside your Homestead. Only share collections you're comfortable sending to it."* (no fake "verified/unverified" trust badges).
- On `appView`: add an **"Undo recent changes"** button (with dry-run count confirmation) calling `POST /v1/apps/{id}:undoChanges`.

## Acceptance Criteria
- `steward::review` flags external URLs, `window.open`, `location.href = "https://..."`, `eval(`, and minified blobs while producing zero false positives on clean apps (including SVG namespaces and `examples/*`).
- `POST /v1/apps/{id}:undoChanges` with `dry_run: true` previews affected records; without `dry_run` it restores modified/deleted records and soft-deletes records created by that app, all recorded in `changes`.
- Upgrade previews prominently warn when a new version adds permissions or accesses additional collections.

## Tests
- Unit tests in `crates/core/src/steward.rs` for each static security warning and `validate_registry_policy`.
- Integration tests in `crates/hub/tests/api.rs` for `POST /v1/apps/{id}:undoChanges` (create + modify + delete by an app → dry-run → undo → verify all original household records restored and app-created records soft-deleted).
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

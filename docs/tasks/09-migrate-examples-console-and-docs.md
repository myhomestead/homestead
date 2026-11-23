# Task 09: Migrate Starter Examples, Console UI & Docs

Status: Pending
Depends on: [Task 01](./01-dynamic-collection-registry.md) through [Task 08](./08-native-client-parity.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Migrate all built-in example apps to declare their own schemas and use the new Web SDK + UI kit, update the Homestead Console UI to display dynamic schemas and app bindings clearly for non-technical families, and update all documentation so every doc in `docs/` reflects the real architecture.

## Why
Examples are both the first apps families install and the canonical templates AI builder agents learn from. Updating examples, console UX, and docs together completes the transition cleanly with zero stale references to hardcoded core domain types.

## Changes Required

### 1. Migrate Bundled Examples (`examples/` & `crates/core/src/examples.rs`)
- **`examples/grocery-list/`**:
  - Declare its own `grocery_items` collection in `manifest.json` (`item`, `aisle`, `quantity`, `checked`, `checked_time`)—showing creative app-owned schema design!
  - Upgrade `index.html` & `app.js` to use `/_homestead/ui.css`, `hs.records.listAll("grocery_items", ...)`, and **live `hs.records.watch("grocery_items", ...)`** so two family members shopping at the same time see items checked off live!
- **`examples/receipt-tagger/`**:
  - Declare its `receipts` collection in `manifest.json` (`merchant`, `purchase_time`, `total`, `tax`, `attachment`).
- **`examples/weekly-digest/`**:
  - Declare its `photos` collection in `manifest.json` (`blob`, `capture_time`, `caption`, `people`) and verify its weekly surface & invite flow end-to-end.
- Keep `the_built_in_examples_match_the_examples_folder` test green!

### 2. Console UI Updates (`crates/hub/console/app.js`)
- **Home & Sidebar (`homeView`, `start`)**:
  - Dynamically refresh `state.types` after installing an app or approving a native app/proposal so newly declared collections appear in the sidebar and Home data grid immediately without a full page reload!
  - Handle nested `object` and `array` field values gracefully in `prettyValue()` inside the Data Explorer (`collectionView`, `recordView`).
- **App Detail (`appView`)**:
  - Show a **"Data & connections"** section listing the app's declared `collections`, its active `bindings` (showing e.g. *"GroceryGo's `chores` → shared with `tasks`"*), and a button to inspect or unlink a binding.
- **Proposals (`proposalView`)**:
  - Render `schema_migration` and `upsert_binding` proposals in plain, family-friendly language (showing field mappings and additive/breaking diffs clearly).

### 3. Documentation Updates (`docs/` & `CLAUDE.md`)
- Update `docs/architecture.md`: replace hardcoded 8 core types with platform primitives (`people`, `blobs`) + dynamic app-defined collections, bindings, and two-tier evolution.
- Update `docs/apps.md` & `docs/building.md`: document `collections` in `manifest.json`, the upgraded `/_homestead/sdk.js`, dynamic `/_homestead/sdk.d.ts`, `/_homestead/ui.css`, `watch()`, and Bridges (`homestead.links`).
- Update `docs/native-apps.md` & `docs/native-library.md`: document declaring schemas directly in `AppConfig` during sign-in (no website required!), `sync_schema()`, blobs, state, and `.local` Home Wi-Fi addresses.
- Update `docs/agents.md`: document the MCP meshing tools (`list_schemas`, `suggest_bindings`, `propose_binding`) and Bridge patterns.
- Update `CLAUDE.md` so future agent sessions follow the new app-defined schema architecture accurately.
- Update `docs/tasks/README.md` marking all tasks Complete.

## Acceptance Criteria
- Installing `grocery-list` on a brand-new Homestead creates the `grocery_items` collection dynamically, appears immediately in the console explorer, and live-syncs via `watch()`.
- All example apps install and pass `the_example_apps_install_and_work_on_sample_data` and `the_built_in_examples_match_the_examples_folder`.
- Full test suite (`cargo test`), strict clippy (`cargo clippy --all-targets -- -D warnings`), and JS syntax checks (`node --check`) pass with zero warnings.

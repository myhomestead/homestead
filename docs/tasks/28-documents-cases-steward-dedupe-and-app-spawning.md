# Task 28: Auto-Linked Case Files, Steward Near-Duplicate Merging & "Build an App From These Docs"

Status: Todo
Depends on: [Task 25](./25-flagship-documents-app-intake-fts-and-packets.md), [Task 27](./27-documents-deadlines-tax-checklists-and-filing-rules.md)
Design reference: [`docs/ingestion.md`](../ingestion.md), [`docs/steward.md`](../steward.md)

## Goal
Deliver the three cross-system capabilities unique to Homestead: **Auto-Linked Case Files** (grouping related documents like EOB + bill + paid receipt via `homestead.links`), **Steward near-duplicate document merge proposals** (e.g. matching an emailed PDF and a mailed paper scan), and **"Turn These Docs Into an App"** (spawning a custom downstream app with retroactive backfill directly from any `Documents` folder, tag, or custom type via App Studio / MCP).

## Why
1. Real household events span multiple documents arriving weeks apart from different sources—Case Files turn scattered PDFs into resolved stories (*"Waiting for EOB → Paid & Filed"*).
2. SHA-256 deduplicates identical files, while Steward near-duplicate detection keeps a 10-year archive clean when the same bill arrives via both email and paper mail.
3. Letting a family click **"Build an app from these docs"** turns `Documents` into the launchpad for Homestead's entire composable personal-software ecosystem (turning lab PDFs into trend charts, car invoices into a maintenance log, or warranties into an appliance tracker—retroactively across existing documents!).

## Changes Required

### 1. Case Files & Smart Link Suggestions (`examples/documents/`)
- **Add `document_cases` collection (`examples/documents/manifest.json`):**
  - `title` (`string`, required — e.g. `"Smile Care Crown — Oct 2026"`, `"Roof Leak Repair"`), `status` (`enum: ["open", "waiting", "resolved"]`), `category` (`string`), `person` (`reference` → `people`), `opened_date` (`timestamp`), `total_amount` (`number`), `notes` (`string`).
  - Link member documents to a case using Homestead's built-in `homestead.links` (`document_cases/{id} —contains→ documents/{id}`), preserving clean cross-collection provenance!
- **Link Suggestion Handler (`examples/documents/handlers/suggest-links.js`, `triggers` on `documents` update + `from_pages: true`):**
  - When a document is classified, searches recent documents (e.g., ±45 days) sharing the same `merchant_or_org` or `person` + similar `amount` (or matching `group_key`), and writes lightweight, non-destructive suggestions into `ext.documents.suggested_links` (never auto-merging or overwriting without user confirmation).
  - In `Documents` UI: shows a clean *"Related document found — Link into a Case?"* prompt, a dedicated **Cases** view showing each case's timeline of linked docs (e.g. Visit Summary → EOB → Bill → Receipt), and a 1-click **Share Case Packet** action!

### 2. Steward Near-Duplicate Detection for Documents (`crates/core/src/steward.rs`)
- Extend the generic Steward's schema-driven duplicate matcher (`crates/core/src/steward.rs`) so collections shaped like documents (containing `file` blob reference plus `merchant_or_org`, `document_date`, and `amount` or matching normalized `title` + `document_date`) flag likely near-duplicates across *different* blob hashes (e.g. an emailed PDF vs. a scanned paper copy of the exact same receipt/bill).
- Preserve existing safety invariants:
  - Never auto-merges; emits a standard reversible `Proposal` (`proposer = "steward"`) with a plain-language summary.
  - When merged, keeps the higher-quality/older record, carries over `ext.*`, `tags`, `collections`, and `links`, attaches the alternate blob as an `ext.steward.alternate_files` reference (never losing a scan!), records `ext.steward.merged_from`, and soft-deletes the duplicate.
  - Never proposes the same pair twice after rejection.

### 3. "Turn These Docs Into an App" — Retroactive App Spawning (`crates/hub/src/agent_tasks.rs`, `examples/documents/App.tsx`, `web/src/console/views/StudioView.tsx`)
- **Document-to-App Handoff Endpoint / SDK Helper:**
  - Allow a signed-in admin or member inside an app page (with explicit confirmation in the Console / App Studio) to launch an `agent_task` (`kind: "build_app"`) seeded with structured context:
    - Target collection (`documents`) + active filter (e.g., `custom_type == "car-service"` or tag `"Warranties"` or folder `document_collections/df_...`)
    - Count of matching documents and **schema-only / user-approved sample summary** (respecting Homestead's privacy boundary—never leaking raw private PDFs to agents without explicit read grants!)
    - Recommended blueprint instructions: subscribe via `triggers` on `documents`, declare `documents:extend` to stamp `ext.<new_app>.linked_resource` (the exact proven pattern in `examples/receipts`!), and include a `from_pages` **Backfill existing documents** handler so the new app populates itself immediately from all existing matching documents!
- **UI Entry Point (`examples/documents/App.tsx` + `web/src/console/views/StudioView.tsx`):**
  - Inside any filtered folder, tag, or custom type in `Documents` with 1+ documents, show a subtle **"Build an app from these docs"** button that navigates to `#/studio?from_collection=documents&...` with the prompt and context pre-filled so the user can tweak their idea and launch Claude/Codex/Gemini in one click!

## Acceptance Criteria
- Users can create a Case File, link multiple documents (e.g., EOB + bill + receipt) via `homestead.links`, view the case timeline, update status (`open` → `resolved`), and accept/dismiss AI/rule-based related-document link suggestions.
- Running `POST /v1/homestead:runSteward` detects two near-duplicate `documents` with different `file` blobs (same `merchant_or_org`, `document_date`, and `amount`), creates a merge Proposal, and approving merges tags/links/ext cleanly while soft-deleting the duplicate and preserving revertability.
- Clicking **"Build an app from these docs"** from a `Documents` folder/tag opens App Studio pre-seeded with the collection, filter, and trigger+backfill blueprint, creating an `agent_task` consumable by Studio harnesses or external MCP agents without leaking private records.

## Tests
- Unit tests in `crates/core/src/steward.rs` for near-duplicate document matching (same merchant+date+amount with different blob hashes), non-matching pairs, merge field/link/alternate-file preservation, and rejection memory.
- Integration tests in `crates/hub/tests/api.rs` covering:
  - Case File creation + `homestead.links` attachment + `suggest-links.js` suggestion generation.
  - Steward near-duplicate proposal creation → admin approval → clean revert.
  - Pre-seeded `build_app` `agent_task` creation from a `documents` filter confirming privacy boundary (zero raw document text leaked without read grant).
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

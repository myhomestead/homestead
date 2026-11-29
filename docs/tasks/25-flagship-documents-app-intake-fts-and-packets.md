# Task 25: Flagship Documents App — Universal Intake, FTS5 Search, Review Queue, Threads & Guest Packets

Status: Done
Depends on: [Task 22](./22-builtin-sources-folder-gmail-and-drop.md), [Task 23](./23-pipelines-console-ui-and-registry.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Turn `examples/documents` into Homestead’s flagship personal vault and household intake router by adding **SQLite FTS5 full-text search** in `homestead-core`, wiring `Documents`’s universal **`intake` handler** (for files, multi-attachment emails, provenance, threads, and updates/deletes), building a **Needs Review triage queue**, adding grounded **"Ask My Documents" Q&A**, and shipping **expiring Guest Packets** (`homestead.surfaces`) for sharing tax/medical/home dossiers with a CPA or family member.

## Why
Ingestion pipelines alone just fill a folder; this task delivers the daily payoff that doesn't exist anywhere else. Files and emails arrive automatically from Gmail, watched folders, and Quick Drop → get full-text indexed and AI-classified privately → low-confidence parses land in a fast Review Queue → confirmed docs flow automatically into `Receipts` (and any future custom app via decoupled triggers) → and you can search inside every PDF, ask questions across your vault, or share an expiring tax packet with your CPA in one click.

## Changes Required

### 1. Core Full-Text Search (FTS5) Across Collections (`crates/core/src/store.rs`, `crates/hub/src/ops.rs`)
- Enable SQLite FTS5 (`rusqlite` bundled SQLite supports FTS5) with a generic `record_fts` virtual table (`path UNINDEXED`, `collection UNINDEXED`, `owner UNINDEXED`, `body`) maintained automatically inside `Store` whenever records are created, updated, soft-deleted, or undeleted (indexing all `string` and `array<string>` field values — no hardcoded collection names!).
- Add optional `search=<query>` query parameter to `GET /v1/{collection}` (and `homestead.records.list(collection, { search })` / Web SDK `hs.records.list(collection, { search })`), combinable with `filter`, `order_by`, binding translation, and owner visibility checks, returning BM25-ranked results (or matching snippets when requested).

### 2. Upgraded `Documents` Schema & Universal `intake` Handler (`examples/documents/`)
- **Schema evolution (`examples/documents/manifest.json`, bump to `2.0.0` / `schema_version: 2`, additive & backwards-compatible with `examples/receipts`!):**
  - Keep existing fields compatible with `examples/receipts/handlers/from-document.js` while adding universal vault/provenance fields:
    - `extracted_text` (`string`): full text from hub PDF/HTML preprocessing + AI OCR summary (indexed automatically by FTS5!).
    - `thumbnail` (`reference` → `blobs`): cached preview thumbnail from hub preprocessing.
    - `review_status` (`enum: ["needs_review", "confirmed", "auto_filed"]`): separates ambiguous AI parses from verified documents.
    - `source_kind` (`string`: e.g. `"email"`, `"file"`, `"manual"`), `source_label` (`string`: pipeline display name, e.g. `"Gmail (Taxes)"`), `source_sender` (`string`), `source_url` (`string`), `group_key` (`string`: email thread or batch ID).
  - Declare the universal intake handler:
    ```json
    {
      "id": "intake",
      "file": "handlers/intake.js",
      "intake": { "accepts": ["file", "email"] }
    }
    ```
  - Declare a Guest Packet surface (`surfaces: [{ "id": "packet", "display_name": "Shared document packet", "page": "packet.html" }]`).
- **Universal Intake Handler (`examples/documents/handlers/intake.js`):**
  - **`ingest.create`:**
    - For `"email"` items with 1+ attachments (`role === "attachment"`): creates one `documents` record per attachment (inheriting email sender, subject context, `group_key`, pipeline `defaults.tags`/folder, and hub-extracted text/thumbnail) and links sibling attachments (and optional archived email body) together via `homestead.links.create(docA, "same_email", docB)`.
    - For `"email"` items with 0 attachments (e.g., HTML donation receipt): creates one `documents` record backed by the archived HTML/text blob and `item.text` in `extracted_text`.
    - For `"file"` items (watched folder, Drive, Quick Drop): creates one `documents` record with `file`, `thumbnail`, `extracted_text`, `file_name`, `mime_type`, provenance, and merged tags/folder.
    - Returns `{ records: [...] }` so the Hub Pipeline Ledger tracks every created document.
  - **`ingest.update` / `ingest.delete`:** Uses `event.existing_records` to update file/text metadata (without clobbering human-edited `title` or `confirmed` fields!) or soft-delete when appropriate.
- **Improved Classifier (`examples/documents/handlers/classify.js`):**
  - Calls `homestead.blobs.inspect(doc.file)` on manual uploads too so drag-and-drop uploads also populate `extracted_text` and `thumbnail`.
  - Passes `extracted_text` alongside `blobs` into `homestead.ai.extract` (faster, more accurate on multi-page PDFs, and works reliably with local models).
  - Sets `review_status = "auto_filed"` when `confidence >= 0.85` and `doc_type !== "other"`, otherwise `"needs_review"`.
  - Keep `examples/receipts` triggering seamlessly on classified medical/charitable docs, and add a helper/pattern so downstream apps can inspect `review_status` and retroactively scan existing `documents` cleanly.

### 3. Flagship `Documents` UI (`examples/documents/App.tsx`, `examples/documents/packet.html`)
- **Full-Text Search Bar + Filters:** Powered by backend FTS5 `search` (finds words inside 30-page PDFs and emails, not just titles!) combined with `doc_type`, folder, person, tag, and `source_label` filters.
- **Needs Review Triage Queue:** Dedicated tab/badge showing count of `needs_review` documents; fast split-pane layout (document preview on the left, editable extracted fields + **Confirm & File** / **Re-classify** actions on the right).
- **Document Detail with Provenance & Threads:** Shows where the doc came from (*"From Gmail · billing@clinic.com"* with optional deep link), lists linked documents (`homestead.links` — sibling email attachments or linked EOB/bill/receipt threads) with 1-click navigation, and displays downstream app badges (e.g., *"Saved as an HSA receipt"*).
- **"Ask My Documents" Q&A Panel (`hs.ai.stream`):** Runs an FTS5 search to gather top matching documents' `extracted_text` + metadata, streams a grounded answer via `hs.ai.stream`, and renders clickable citations straight to the referenced documents (gracefully hidden/explained when AI is off).
- **Expiring Guest Packets (`homestead.surfaces`):** Select any folder, tag, or filter (e.g. `"2026 Tax Year"`) → click **Share Packet** → publishes a read-only Guest Surface (`packet.html`) showing a clean summary table (totals by category/tax year) and safe download links (`hs.blobs.url`) for each included PDF, shareable via Homestead’s standard invite link!

### 4. Sync Embedded Examples & Registry (`crates/core/src/examples.rs`, `registry/apps/documents.json`)
- Update embedded `EXAMPLES` and `registry/apps/documents.json` hash/version after `examples/documents` changes.

## Acceptance Criteria
- SQLite FTS5 `search` finds terms buried inside multi-page PDF `extracted_text` and email bodies while respecting owner visibility, soft deletes, and binding translations.
- End-to-end flow works automatically: drop a medical receipt PDF into a watched folder (or sync a multi-attachment email from mock Gmail) → `Documents` intake creates linked records with thumbnails, extracted text, and provenance → `classify.js` extracts metadata → `Receipts` trigger automatically creates an `hsa_receipts` record!
- Low-confidence classifications land in **Needs Review** and flip cleanly to `confirmed` on 1-click confirmation.
- "Ask My Documents" streams grounded answers with clickable citations (and degrades cleanly when AI is `off`).
- Publishing a Guest Packet generates a working guest invite surface where a guest can inspect the summary and download only the included packet PDFs (zero access to other household documents).

## Tests
- Unit tests in `crates/core/src/store.rs` for FTS5 indexing on create/update/soft-delete/undelete, owner scoping, and combined `search` + CEL `filter`.
- Integration tests in `crates/hub/tests/api.rs`:
  - Full chain test: `gmail` mock (email with 2 PDFs) → Pipeline → `Documents` `intake.js` (verifying 2 linked records via `homestead.links`, `extracted_text`, provenance, and `existing_records` update) → `classify.js` (stub AI) → `Receipts` trigger!
  - Full chain test: `folder-watcher` → Pipeline → `Documents` → FTS5 `GET /v1/documents?search=...` matching text inside the PDF.
  - Guest Packet surface test verifying guests can read packet summary + included blobs and get `404`/`403` on non-packet blobs/records.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

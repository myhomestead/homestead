# Task 26: Scanned PDF OCR, Split/Merge Scans & Mobile Quick-Access Wallet

Status: Done
Depends on: [Task 21](./21-fs-watcher-webhooks-and-blob-preprocessing.md), [Task 25](./25-flagship-documents-app-intake-fts-and-packets.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Make `Documents` effortless for real-world paper and mobile workflows by adding **local OCR for scanned image-only PDFs and photos** in hub preprocessing, **Split & Merge PDF/photo tools**, and a **pinned offline-friendly Mobile Wallet strip** for 3-second retrieval of insurance cards, IDs, and registrations.

## Why
Digital PDFs from email have embedded text layers, but scanned paper mail and iPhone photos of receipts/cards do not—leaving them invisible to FTS5 search without OCR. Meanwhile, desktop scanners frequently bundle 5 receipts into one PDF while phones produce 3 separate photos of one letter, and the #1 everyday phone use case for a family vault is pulling up an insurance card or registration at a check-in desk in seconds.

## Changes Required

### 1. Local OCR in Hub Blob Preprocessing (`crates/hub/src/preprocess.rs`, `desktop-macos/`)
- Extend `crates/hub/src/preprocess.rs` so when pure-Rust PDF text extraction returns empty (or minimal whitespace) on a PDF, or when ingesting an image blob (`image/jpeg`, `image/png`, `image/webp`, normalized `image/heic`), the hub runs local OCR when an OCR backend is available:
  - **macOS (`desktop-macos/` or lightweight Swift/Vision CLI helper):** Invoke Apple Vision `VNRecognizeTextRequest` (fast, accurate, zero cloud traffic, zero extra model downloads, works offline on Apple Silicon/Intel Macs).
  - **Linux / fallback:** Auto-detect `tesseract` on `PATH` if installed, or gracefully leave `extracted_text` empty (allowing AI classification to still run via vision tier).
- Store OCR output in `blob_derived.extracted_text` (cached by `sha256`, bounded to 512 KB) and record `ocr_engine` (`"apple_vision" | "tesseract" | "pdf_text" | "none"`).
- Add an admin/app action `POST /v1/blobs/{id}:reprocess` (or re-index helper) so existing documents can be backfilled with OCR text after enabling an OCR backend.

### 2. Hub-Assisted PDF Split & Merge (`crates/hub/src/blobs.rs`, `crates/hub/src/runtime.rs`)
- Add safe, bounded Rust PDF utilities (using `lopdf` / pure-Rust PDF assembly):
  - **`POST /v1/blobs:mergeToPdf`** (requires `blobs:read` + `blobs:write`): merges an ordered list of image blobs (`jpeg`/`png`/`webp`/normalized `heic`) and/or PDF blobs into a single new content-addressed PDF blob (enforcing max page count e.g. `100` and max output size `50 MB`).
  - **`POST /v1/blobs:splitPdf`** (requires `blobs:read` + `blobs:write`): splits a multi-page PDF blob into multiple new PDF blobs by explicit page ranges (e.g. `[[1, 2], [3, 3], [4, 6]]`).
- Expose matching helpers in Web SDK (`hs.blobs.mergeToPdf`, `hs.blobs.splitPdf`) and QuickJS (`homestead.blobs.mergeToPdf`, `homestead.blobs.splitPdf`) while never deleting source blobs until the user explicitly removes the original document (preserving full `changes` undo history).

### 3. `Documents` Split/Merge UI & Mobile Quick-Access Wallet (`examples/documents/`)
- **Schema update (`examples/documents/manifest.json`, additive):**
  - Add `pinned_wallet` (`bool`, default `false`) and `wallet_category` (`enum: ["insurance", "id", "vehicle", "medical", "emergency", "other"]`) to `documents`.
- **Split & Merge Workflows (`examples/documents/App.tsx`):**
  - **Split scan dialog** on multi-page PDF documents: shows page count / page range selector (e.g., *"Split every page"* or custom ranges like `1-2, 3, 4-5`), creates new `documents` records for each split range (triggering `classify.js` automatically), and optionally archives/soft-deletes the combined scan with 1-click Undo.
  - **Merge into 1 document** action when selecting 2+ documents (e.g., 3 snapped photos of a multi-page letter): merges into one PDF, links or replaces the originals cleanly, and re-runs `classify.js`.
- **Mobile Wallet Strip & Multi-Page Capture:**
  - Pin any document to **Quick Access / Wallet** (`pinned_wallet: true`); render a compact horizontal card strip at the top of `Documents` showing instant previews for Insurance Cards, IDs, and Vehicle Registration.
  - Cache pinned wallet document metadata and preview blobs in the browser Cache API / service worker (scoped to the app's isolated origin, cleared on sign-out) so cards open instantly even with flaky clinic/DMV cell reception.
  - Streamline the mobile **Scan / Add** button to accept multiple camera photos in one flow and automatically merge them into a single PDF when 2+ pages are captured.

## Acceptance Criteria
- A scanned image-only PDF or photo ingested via folder/Gmail/upload gets OCR text stored in `blob_derived.extracted_text` (when macOS Vision or `tesseract` is available) and becomes immediately findable via FTS5 `GET /v1/documents?search=...`.
- Merging 3 images/PDFs produces a valid multi-page PDF blob, and splitting a 4-page PDF by ranges `[[1,2],[3,4]]` produces two valid 2-page PDF blobs with full revision/undo safety.
- Pinning a document places it in the **Quick Access / Wallet** strip at the top of `Documents`, and unpinning removes it cleanly.
- All operations degrade gracefully when no external OCR binary is installed on headless CI runners.

## Tests
- Unit tests in `crates/hub/src/preprocess.rs` for OCR engine dispatch, `sha256` caching, and graceful fallback when OCR is unavailable.
- Unit & integration tests in `crates/hub/tests/api.rs` for `POST /v1/blobs:mergeToPdf` and `POST /v1/blobs:splitPdf` (including scope enforcement, invalid page ranges, and owner visibility checks).
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

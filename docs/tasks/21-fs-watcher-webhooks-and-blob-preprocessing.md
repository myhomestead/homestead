# Task 21: Sandboxed Folder Watcher (`fs`), Write-Only Webhooks & Hub Blob Preprocessing

Status: Done
Depends on: [Task 20](./20-source-runtime-net-auth-and-pipeline-engine.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Add the remaining two v1 Source capabilities—**sandboxed local folder watching (`fs`)** and **write-only inbound webhooks (`webhook` + Drop Keys)**—plus **hub-side blob preprocessing** (HEIC normalization, PDF text extraction, thumbnail rendering, and HTML-to-text extraction) so every ingested file or email is immediately searchable and compatible with both local and cloud vision models.

## Why
1. Local folders (Downloads, iCloud Drive, ScanSnap/scanner output) are a primary document source and require real OS watching, write-settle debouncing, and strict path jailing.
2. Write-only Drop Keys unlock iOS Share Sheet / Apple Shortcuts and email-forwarding webhooks without ever exposing a read token.
3. Today `crates/hub/src/ai.rs` rejects `image/heic` (standard iPhone photos) and passes raw `application/pdf` to local OpenAI-compatible vision models (which most Ollama models fail on), while `Documents` has no extracted text layer for full-text search. Solving preprocessing centrally in the hub lifts every document-consuming app at once.

## Changes Required

### 1. Sandboxed Local Folder Capability & Watcher (`crates/hub/src/fs_watcher.rs` — new module)
- **Dependency:** Add `notify` (cross-platform FSEvents/inotify watcher) to workspace `Cargo.toml` and `crates/hub/Cargo.toml`.
- **Strict Path Jail (`FolderJail`):**
  - Pipeline stores `folder_path` (validated to exist and be an admin-configured directory on save).
  - Every `rel_path` passed by JS is validated: reject absolute paths, `..` components, null bytes, and symlinks whose canonical target escapes the canonical root directory.
- **Source QuickJS `homestead.fs` API (exposed *only* when `capabilities.fs` is declared):**
  - `homestead.fs.list(subpath?)` → `Array<{ path, name, is_dir, bytes, mtime, mime_type }>` (recursive cap e.g. 1,000 entries).
  - `homestead.fs.importToBlob(rel_path)` → hashes & streams file in Rust into `Store::put_blob`, returning `{ blob, sha256, bytes, mime_type, file_name, mtime }`.
  - `homestead.fs.archive(rel_path, dest_subfolder?)` → only when `fs.mode == "read_and_archive"`; moves file into `<root>/<dest_subfolder || "Imported">/<rel_path>` (handling filename collisions safely, never permanently deleting files).
- **OS Watcher + Write-Settle Debounce + Startup Catch-Up:**
  - Watches active `watch`-triggered pipelines; on file create/modify events, waits `settle_ms` (verifying file size & mtime stopped changing across two checks so multi-page scanner PDFs aren't read mid-write) before triggering `run_pipeline` with `event.type = "watch"` and `event.files = [...]`.
  - Runs one catch-up sweep on hub startup (and on pipeline enable) so files dropped while the computer was asleep are never missed.
- **macOS Native Folder Picker Helper (`desktop-macos/` — optional/lightweight):**
  - Expose a local-only or menu-bar folder selection convenience if running inside the macOS desktop app, while keeping standard path input + live existence check working in the browser console.

### 2. Inbound Write-Only Webhooks & Drop Keys (`crates/hub/src/pipelines.rs`, `crates/hub/src/lib.rs`)
- **Drop Key Management (admin-only):**
  - `POST /v1/pipelines/{id}:rotateDropKey` generates a high-entropy write-only key (`hsd_...`), stores only its SHA-256 hash in `pipelines.drop_key_hash`, and returns the plaintext key once.
  - Ensure `hsd_...` tokens are **rejected** by standard `/v1/*` authentication (`crates/hub/src/auth.rs`)—they authenticate *only* `POST /v1/ingest/{pipeline_id}`.
- **Inbound Endpoint (`POST /v1/ingest/{pipeline_id}`):**
  - Authenticates `Authorization: Bearer hsd_...` (or `X-Homestead-Drop-Key`) against `pipelines.drop_key_hash` with rate limiting.
  - Enforces `capabilities.webhook.max_body_bytes` (default 25 MB, hard cap 50 MB).
  - Stores raw upload (or multipart file parts) as temporary/content-addressed blobs in Rust, invokes the Source's `webhook` handler with `event = { type: "webhook", request: { content_type, file_name, headers, body_blob, parts } }`, and runs the normal Hub Pipeline Ledger delivery synchronously (returning `{ run_id, imported, updated, skipped }`).

### 3. Hub-Side Blob Preprocessing (`crates/hub/src/preprocess.rs`, `crates/core/src/blob.rs`, `crates/hub/src/ai.rs`)
- **Cached Metadata Table (`blob_derived` in `crates/core/src/blob.rs`):**
  - Keyed by `sha256` (so deduplicated blobs are preprocessed once!): stores `extracted_text`, `page_count`, `normalized_image_blob` (e.g. JPEG from HEIC or rendered Page-1 PNG of a PDF), `thumbnail_blob` (compact JPEG/WebP preview), `status`, `update_time`.
- **Preprocessors (`crates/hub/src/preprocess.rs`):**
  - **PDF text extraction:** Pure-Rust text extraction (e.g. `pdf-extract` / `lopdf` with graceful fallback when a PDF is scanned image-only) storing extracted text (bounded e.g. 512 KB).
  - **PDF page-1 & thumbnail rendering:** Uses macOS built-in `qlmanage` / `sips` / `PDFKit` helper or optional `pdftoppm` when available on PATH, degrading gracefully to `None` on headless Linux without renderers.
  - **HEIC/HEIF normalization:** Converts `image/heic` / `image/heif` to JPEG using macOS `sips` (or available image decoder) so previews work in every browser and AI vision calls work cleanly.
  - **HTML / EML text extraction:** Strips `<script>`, `<style>`, and HTML tags cleanly into readable UTF-8 text.
- **Integration with Pipeline Delivery & `homestead.ai`:**
  - Before invoking a target App's `intake` handler, preprocess blobs on emitted `IngestItem`s and enrich each `IngestBlob` with `{ extracted_text?, thumbnail_blob?, normalized_image_blob?, page_count? }`.
  - Expose read-only `homestead.blobs.inspect(path)` in the **App** runtime (`crates/hub/src/runtime.rs`) so apps (like `Documents` on manual upload) can access the exact same cached text & thumbnail!
  - Update `crates/hub/src/ai.rs`: allow `image/heic` (substituting `normalized_image_blob` automatically) and, when routing an `application/pdf` to a **local** OpenAI-compatible vision model (Ollama/LM Studio), automatically substitute `normalized_image_blob` (plus extracted text context) so local models classify PDFs reliably!

## Acceptance Criteria
- `FolderJail` strictly blocks `..`, absolute paths, and symlinks pointing outside the configured folder; `fs.archive` safely moves processed files inside the jail without deleting data.
- Dropping a file into a watched folder triggers ingestion automatically after `settle_ms` debounce; files added while the hub is stopped are caught up on startup.
- A Drop Key (`hsd_...`) succeeds on `POST /v1/ingest/{pipeline_id}` and receives `401`/`403` on every other `/v1/*` read/write endpoint.
- Preprocessing extracts embedded text from text PDFs and HTML blobs, caches results by `sha256`, normalizes HEIC images when a converter is available, and lets local Ollama vision mocks receive rendered images for PDFs.
- App handlers can call `homestead.blobs.inspect(path)` to retrieve cached extracted text and thumbnail references.

## Tests
- Unit tests in `crates/hub/src/fs_watcher.rs` for path-jail traversal/symlink rejection, `archive` collision handling, and write-settle debounce.
- Unit tests in `crates/hub/src/preprocess.rs` for HTML-to-text sanitization, text-PDF extraction, `sha256` caching, and graceful degradation when external image/PDF renderers are absent.
- Integration tests in `crates/hub/tests/api.rs` covering:
  - End-to-end watched folder drop → `intake` handler delivery → re-drop dedupe → file modify update.
  - Drop Key rotation → `POST /v1/ingest/{pipeline_id}` delivery → rejection of Drop Key on `GET /v1/people` and `GET /v1/blobs`.
  - `homestead.ai.extract` with a preprocessed PDF/HEIC blob routed to a mock local Ollama server.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

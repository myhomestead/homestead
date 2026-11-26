# Task 29: Hybrid Semantic Search (`embed` Tier) & Human-Readable 20-Year Archive Export

Status: Todo
Depends on: [Task 15](./15-homestead-ai-service.md), [Task 25](./25-flagship-documents-app-intake-fts-and-packets.md)
Design reference: [`docs/ingestion.md`](../ingestion.md), [`docs/app-ai-service.md`](../app-ai-service.md)

## Goal
Activate Homestead’s reserved **`embed` AI tier** for privacy-preserving **hybrid semantic + FTS5 search** across collections, and add a **1-click Human-Readable Clean Archive Export** (organized folders + `index.csv` / `index.json` inside a portable ZIP) so families have complete 20-year confidence storing their most critical lifetime records in Homestead.

## Why
1. SQLite FTS5 (Task 25) excels at exact words (`"EIN"`, `"VIN"`, `"Dr. Patel"`), but real-life queries are often conceptual (*"roof leak repair quote"` matching `"Shingle flashing estimate — Ace Contracting"`). Turning on the `embed` tier already reserved in `docs/app-ai-service.md` gives every Homestead app—especially `Documents` search and "Ask My Documents"—true hybrid search while respecting `local_only` locks and quotas.
2. Encrypted `.hsbackup` files are essential for disaster recovery, while a 1-click **human-readable folder/ZIP export** (`2026/Medical/2026-04-12_Smile-Care_$142.pdf` + `index.csv`) removes the last psychological fear of long-term lock-in.

## Changes Required

### 1. Activate the `embed` Tier in `AiService` (`crates/core/src/ai.rs`, `crates/hub/src/ai.rs`, `web/src/console/views/SettingsView.tsx`)
- **Settings & Capabilities (`crates/core/src/ai.rs`):**
  - Add `embed` tier mapping alongside `fast`, `smart`, and `vision` in `AiSettings.tiers` (auto-suggesting local embedding models like `nomic-embed-text` / `mxbai-embed-large` / `bge-*` when Ollama or LM Studio is detected!).
  - Include `tiers.embed: bool` in `GET /v1/ai/capabilities` and `homestead.ai.capabilities()`.
- **Embedding Provider Adapters (`crates/hub/src/ai.rs`):**
  - Support local Ollama (`/api/embed` / `/v1/embeddings`), OpenAI-compatible (`/v1/embeddings`), and Gemini embeddings—enforcing per-app `local_only` locks, daily quotas, and `access_log` auditing just like `generate`.
  - Provide deterministic sandbox stub vectors in sandbox mode so tests run offline and instantaneously.

### 2. Generic Hybrid Search Engine (`crates/core/src/store.rs`, `crates/hub/src/ops.rs`, `sdk/js/homestead.js`)
- **Storage (`record_embeddings` table in `crates/core/src/store.rs`):**
  - `(path, chunk_index, model_id, dims, vector_blob, text_hash, update_time)` indexed by `(collection, owner)`.
  - Maintain lazily/incrementally via a bounded background indexing worker whenever records are created/updated/deleted (chunking long text fields like `documents.extracted_text` into ~1,000-char overlapping chunks, skipping re-embedding when `text_hash` is unchanged, and cleaning up on soft-delete).
- **Hybrid Query (`GET /v1/{collection}?search=...&search_mode=auto|fts|semantic|hybrid`):**
  - `fts`: pure SQLite FTS5 BM25 (from Task 25).
  - `semantic`: cosine similarity over `record_embeddings` filtered by owner visibility and CEL `filter`.
  - `hybrid` / `auto`: fuses FTS5 BM25 and semantic rankings via **Reciprocal Rank Fusion (RRF)** when `embed` is configured and vectors exist, transparently falling back to pure FTS5 when `embed` is `off` or an app is `local_only` with a cloud embedder!
- **SDK & `Documents` Integration (`sdk/js/homestead.js`, `examples/documents/App.tsx`):**
  - Pass `search_mode` through `hs.records.list(collection, { search, search_mode })`.
  - Upgrade `Documents`’s search bar and **"Ask My Documents"** Q&A retrieval to use `search_mode: "auto"` (showing a subtle *"Semantic + Keyword"* badge when `embed` is active).

### 3. Human-Readable 20-Year Archive Export (`crates/hub/src/blobs.rs`, `examples/documents/`)
- **Reusable Streaming ZIP Export Endpoint (`POST /v1/blobs:exportZip` or `POST /v1/apps/{id}:exportBundle`):**
  - Accepts a manifest of `{ archive_name, entries: [{ path_in_zip, blob? , text_content? }] }` (enforcing `blobs:read`, owner visibility, safe relative zip paths with no `..`, and bounded total size) and streams a standard ZIP archive using `zip` (or existing `flate2` + simple stored/deflated ZIP writer).
- **Clean Archive Builder in `Documents` (`examples/documents/App.tsx` + `handlers/export-archive.js`):**
  - Filter by **All documents**, **Tax Year** (e.g. `2026`), **Folder**, **Tag**, or **Person**.
  - Generates clean, deterministic, OS-safe filenames:
    `<year>/<folder_or_doc_type>/<YYYY-MM-DD>_<merchant_or_title>[_<amount>].<ext>` (handling filename collisions cleanly with `-2`, `-3` suffixes).
  - Includes a top-level `index.csv` (spreadsheet-ready for an accountant or personal records) and `index.json` (full structured metadata + provenance + case links) alongside every original file.
  - One-click **Download Archive (.zip)** button in `Documents` Settings/Toolbar.

## Acceptance Criteria
- Admins can configure a local (mock Ollama) or cloud embedding model for the `embed` tier in Settings, and per-app `local_only` locks prevent cloud embedding calls strictly.
- `GET /v1/documents?search=...&search_mode=hybrid` fuses FTS5 and embedding results via RRF, finds semantically related documents without exact keyword overlap, respects owner visibility and soft deletes, and falls back cleanly to FTS5 when `embed` is `off`.
- Downloading a **Clean Archive (.zip)** from `Documents` produces a valid ZIP archive containing cleanly named files organized by year and category, plus valid `index.csv` and `index.json`, with zero path-traversal issues and strict scope/visibility enforcement.

## Tests
- Unit tests in `crates/core/src/ai.rs` and `crates/core/src/store.rs` for `embed` tier config, cosine similarity + RRF fusion, chunk hashing/dedupe, and soft-delete cleanup.
- Integration tests in `crates/hub/tests/api.rs`:
  - Mock Ollama/OpenAI embeddings server → background record indexing → hybrid search ranking + `local_only` fallback to FTS5.
  - `POST /v1/blobs:exportZip` verifying valid ZIP structure, safe filename sanitization, `index.csv` / `index.json` contents, and rejection of unauthorized/foreign-owner blobs.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

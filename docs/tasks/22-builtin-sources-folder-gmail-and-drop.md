# Task 22: Built-In Source Plugins (`folder-watcher`, `gmail`, `quick-drop`)

Status: Todo
Depends on: [Task 21](./21-fs-watcher-webhooks-and-blob-preprocessing.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Ship three production-quality, zero-Steward-warning built-in Source plugins—**Watched Folder (`folder-watcher`)**, **Gmail (`gmail`, BYO Google OAuth2)**, and **Quick Drop (`quick-drop`)**—embedded into the hub (like `examples/`) so every Homestead works with local folders, Gmail, and iOS/CLI drops out of the box and agents have idiomatic reference plugins to learn from.

## Why
Validating the generic one-way Source interface against all three capability classes (`fs`, `net` + OAuth2 + base64url attachments, and `webhook` Drop Keys) proves the platform design end-to-end and delivers immediate daily document ingestion before building custom community/agent sources.

## Changes Required

### 1. Built-In Sources Directory & Embedding (`examples/sources/`, `crates/core/src/examples.rs`)
- Organize built-in source plugins under `examples/sources/{folder-watcher,gmail,quick-drop}/` and embed them in `crates/core/src/examples.rs` (`BUILTIN_SOURCES`, verified in `tests/api.rs` to stay in sync with disk just like `EXAMPLES`).
- Expose `POST /v1/sources:installExample` (or `GET /v1/sources/examples`) mirroring `apps:installExample` so setup flows and tests can install built-in sources offline.

### 2. `examples/sources/folder-watcher/` (Local / iCloud / Scanner Folder Plugin)
- **Manifest (`kind: "source"`, `id: "folder-watcher"`):**
  - `capabilities.fs.mode = "read_and_archive"`
  - `triggers`: `[{ "kind": "watch", "settle_ms": 1500, "handler": "handlers/ingest.js" }]`
  - `config`:
    - `archive_mode`: enum `["keep", "move_to_imported"]` (default `"keep"`)
    - `archive_folder`: string (default `"Imported"`)
    - `subfolder_tags`: bool (default `true` — converts parent folder segments into `hints.tags`, e.g., `2026/Medical/bill.pdf` → `["2026", "Medical"]`)
    - `extensions`: string_list (default `["pdf", "png", "jpg", "jpeg", "heic", "webp", "txt", "html", "csv"]`, empty = all files)
    - `ignore_hidden`: bool (default `true` — skips dotfiles, `.DS_Store`, `*.tmp`, `*.part`, `*.crdownload`, and the `archive_folder` subtree)
  - `emits`: `["file"]`
- **Handler (`handlers/ingest.js`):**
  - On `event.type === "watch"`, processes `event.files`; on `"manual"` / `"preview"`, lists files via `homestead.fs.list()`.
  - Calls `homestead.fs.importToBlob(rel_path)`, computes `external_id = "file:" + rel_path` (or `file:sha256:...` when `archive_mode == "move_to_imported"` so moving doesn't break dedupe), sets `content_hash = "sha256:" + blob.sha256`, attaches subfolder `hints.tags` and `hints.folder`, emits `kind: "file"`.
  - When `archive_mode === "move_to_imported"` and `event.type !== "preview"`, calls `homestead.fs.archive(rel_path, archive_folder)`.

### 3. `examples/sources/gmail/` (Gmail REST API + BYO Google OAuth2)
- **Manifest (`kind: "source"`, `id: "gmail"`):**
  - `capabilities.network.allow = ["gmail.googleapis.com"]`
  - `capabilities.auth`: `oauth2` (`provider: "google"`, `authorize_url: "https://accounts.google.com/o/oauth2/v2/auth"`, `token_url: "https://oauth2.googleapis.com/token"`, `scopes: ["https://www.googleapis.com/auth/gmail.readonly"]`, `inject: { header: "Authorization", prefix: "Bearer " }`)
  - `triggers`: `[{ "kind": "schedule", "every": "15m", "handler": "handlers/sync.js" }]`
  - `config`:
    - `query`: string (default `"label:Homestead"`)
    - `lookback_days`: number (default `30`, initial backfill window)
    - `include_body_without_attachments`: bool (default `true`)
    - `max_messages_per_sync`: number (default `50`)
  - `emits`: `["email"]`
- **Handler (`handlers/sync.js`):**
  - **Initial sync / backfill (or expired `historyId` 404 recovery):** Calls `GET /gmail/v1/users/me/messages?q=<query> newer_than:<lookback_days>d` with pagination up to `limit` (on `preview`) or `max_messages_per_sync`. Captures latest `historyId` from profile/messages into `homestead.state`.
  - **Incremental sync:** Uses saved `historyId` via `GET /gmail/v1/users/me/history?startHistoryId=...&historyTypes=messageAdded&historyTypes=labelAdded` (re-checking message against `query`/labels or falling back cleanly to `messages.list` with `after:<last_epoch>` when complex search queries are used).
  - **Message parsing & attachments:**
    - Fetches message `format=full` (`GET /gmail/v1/users/me/messages/{id}?format=full`), walks MIME `payload.parts` recursively.
    - Extracts headers (`Subject`, `From`, `To`, `Date`, `Message-ID`), plain-text body, and HTML body (saving HTML body via `homestead.blobs.putText` with `role: "original"` when present).
    - For every attachment part (`body.attachmentId`), calls `homestead.net.fetchToBlob("https://gmail.googleapis.com/gmail/v1/users/me/messages/{id}/attachments/{attId}", { mime_type, file_name, extract_json_base64: { path: "data", encoding: "base64url" } })` so large PDFs/images never enter QuickJS memory!
    - Resolves Gmail label IDs to human label names (cached in `homestead.state`) for `hints.tags`.
    - Emits `IngestItem` with `external_id: "gmail:" + msg.id`, `kind: "email"`, `group_key: "gmail:thread:" + msg.threadId`, `source_url: "https://mail.google.com/mail/u/0/#all/" + msg.id`, `occurred_time`, `title`, `text`, `blobs`, and `data: { from, to, subject, message_id, labels }`.

### 4. `examples/sources/quick-drop/` (Inbound Webhook / iOS Shortcut / CLI Drop)
- **Manifest (`kind: "source"`, `id: "quick-drop"`):**
  - `capabilities.webhook = { max_body_bytes: 26214400 }`
  - `triggers`: `[{ "kind": "webhook", "handler": "handlers/receive.js" }]`
  - `config`: `default_tags: string_list`
  - `emits`: `["file", "link"]`
- **Handler (`handlers/receive.js`):**
  - Handles raw binary uploads (`application/pdf`, `image/*`), `multipart/form-data` uploads (multiple files + optional `title`/`tags` fields), and JSON payloads (`{ title, text, url, tags }`).
  - Emits `"file"` (for file uploads) or `"link"` (for URL/note drops) with deterministic `external_id` derived from blob SHA-256 (or request ID for text notes) so accidental double-taps deduplicate cleanly.

## Acceptance Criteria
- All three built-in sources pass `SourceManifest::validate`, `steward::review_source` with **zero warnings**, and `node --check`.
- `folder-watcher` ingests dropped PDFs/images, attaches subfolder tags, skips hidden/temp files, archives to `Imported/` when configured, and produces zero duplicates on re-scan.
- `gmail` authenticates via BYO OAuth2 mock, handles paginated initial backfill, incremental `historyId` sync, `404` expired-history recovery, HTML-only emails, and multi-attachment base64url PDF downloads via `fetchToBlob`.
- `quick-drop` accepts both raw PDF/image posts and JSON note/link posts via Drop Key and deduplicates identical uploads.

## Tests
- Syntax check all handler JS files (`node --check`).
- Embedded sync check in `crates/hub/tests/api.rs` verifying `BUILTIN_SOURCES` matches `examples/sources/` on disk and all three produce zero Steward warnings.
- Integration tests in `crates/hub/tests/api.rs`:
  - `folder-watcher` end-to-end against a temp directory (`keep` and `move_to_imported` modes, subfolder tags, `.DS_Store` / `*.part` ignore, preview mode).
  - `gmail` end-to-end against a local mock Gmail REST API server (label resolution, initial backfill, multi-attachment base64url PDF extraction, HTML-only receipt email, incremental `historyId` sync, expired `historyId` fallback, preview mode).
  - `quick-drop` end-to-end via `POST /v1/ingest/{pipeline_id}` with Drop Key.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `make lint-js`.

# Task 20: One-Way Source Runtime (`net`, BYO OAuth2, `fetchToBlob`) & Pipeline Delivery Engine

Status: Done
Depends on: [Task 19](./19-source-manifests-pipelines-and-ledger.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Implement the isolated **Source QuickJS runtime** (`net.fetch`, `net.fetchToBlob` with streaming binary & JSON base64/base64url extraction, `blobs.putText`, `state`, `ingest.emit`/`delete`), **generic BYO OAuth2 loopback sign-in** for pipelines, the **Hub Pipeline Delivery Engine** (idempotency diffing, `existing_records` tracking, delivery to App `intake` handlers, dry-run previews, retries, 1-click batch Undo, and scheduled execution), and the AEP HTTP API routes.

## Why
This task turns the core model into a working end-to-end ingestion engine. Separating the Source JS prelude from the App JS prelude enforces the one-way airlock at runtime (Source code physically cannot read household records or secrets), while Rust-side `fetchToBlob` streaming + base64 JSON extraction lets Gmail, Outlook, Google Drive, and other API plugins ingest multi-megabyte attachments without blowing QuickJS's 64 MB memory cap.

## Changes Required

### 1. One-Way Source QuickJS Runtime (`crates/hub/src/source_runtime.rs` — new module)
- **Dedicated Source Prelude (airtight isolation):**
  - Expose *only*: `homestead.net.{fetch, fetchToBlob}`, `homestead.blobs.putText`, `homestead.state.{get, update}`, `homestead.ingest.{emit, delete}`, `homestead.log` (and `homestead.fs.*` gated on capability in Task 21).
  - Explicitly omit `homestead.records`, `homestead.links`, `homestead.blobs.get`, `homestead.blobs.readText`, `homestead.surfaces`, and `homestead.ai`.
  - Keep strict 64 MB RAM cap, 10s JS CPU guard, separate per-request network I/O timeout (e.g. 30s excluded from JS CPU budget), max 200 emitted items per run, and max 50 HTTP calls per run (configurable for tests).
- **`homestead.net.fetch(url, opts)`:**
  - Parse URL, enforce `https://` (with an explicit test-only loopback base-URL override map for unit/integration mock servers), and verify host matches `capabilities.network.allow` exactly.
  - Perform DNS resolution SSRF check before connecting: reject loopback, RFC1918 private, link-local, and multicast IP ranges (disabled only for the explicit test mock override).
  - Inject credentials from `<db>.source-secrets` at the host layer based on `capabilities.auth`:
    - `api_key`: inject configured header/prefix or query param.
    - `basic`: inject `Authorization: Basic ...`.
    - `oauth2`: check expiry (60s skew), perform serialized refresh-token exchange against `auth.token_url` using stored BYO `client_id`/`client_secret`, persist refreshed tokens to sidecar, and inject `Authorization: Bearer ...`.
  - Never expose injected auth headers back to JS; cap response body size (e.g. 10 MB for JSON/text `fetch`).
- **`homestead.net.fetchToBlob(url, opts)`:**
  - Same allowlist, SSRF, and auth injection checks.
  - Mode 1 (raw binary): streams HTTP response directly into `Store::put_blob` (up to 50 MB), returning `{ blob, sha256, bytes, mime_type }`.
  - Mode 2 (JSON base64/base64url extraction, for Gmail & Outlook Graph): supports `extract_json_base64: { path: "data", encoding: "base64url" | "base64" }`, parses JSON and decodes directly into `Store::put_blob` in Rust without moving megabytes into QuickJS.
- **Dry-Run Preview Mode (`event.type === "preview"`):**
  - Passes `event.limit` (default `5`), suppresses `homestead.state.update` persistence, buffers emitted `IngestItem`s in memory, and cleans up/skips ledger writes.

### 2. Generic BYO OAuth2 Flow for Pipelines (`crates/hub/src/source_oauth.rs` — new module)
- Reuse the loopback PKCE callback pattern from `crates/hub/src/openai_siwc.rs`:
  - Admin saves BYO `oauth_client_id` + `oauth_client_secret` via `PATCH /v1/pipelines/{id}/secrets` (write-only, stored in `<db>.source-secrets`).
  - `POST /v1/pipelines/{id}:startOAuth` spins up a short-lived loopback listener (`http://127.0.0.1:<port>/oauth/callback`), builds the provider authorize URL with PKCE S256 + `state` + `access_type=offline` + `prompt=consent` (for Google refresh tokens), and returns `{ attempt_id, authorize_url, redirect_uri }`.
  - Callback verifies `state`, exchanges code at `auth.token_url`, saves access + refresh tokens in sidecar, and returns a clean HTML confirmation page.
  - `GET /v1/pipelines/{id}/oauth-status` reports `{ state: "pending" | "completed" | "failed", connected, error? }`.
  - `POST /v1/pipelines/{id}:disconnectOAuth` revokes/clears stored tokens.

### 3. Hub Pipeline Delivery Engine (`crates/hub/src/pipelines.rs` — new module)
- **End-to-End Sync Orchestration (`run_pipeline`):**
  1. Create a `source_runs` row (`state: "running"`).
  2. Execute the Source plugin handler via `source_runtime` to collect emitted `IngestItem`s and `delete(external_id)` calls.
  3. For each emitted item:
     - Compute/normalize `content_hash` and inspect `ingested_items` for `(pipeline_id, external_id)`.
     - If `status == "delivered"` and `content_hash` matches → increment `skipped_count` and skip delivery.
     - Otherwise determine event type: `"ingest.create"` (no prior record) or `"ingest.update"` (prior `records_json` passed as `event.existing_records`).
     - Invoke the target app's declared `intake` handler inside the existing network-blind `Runtime` (`crates/hub/src/runtime.rs`), passing `{ type, item, pipeline: { id, display_name, source_id, defaults }, existing_records }`.
     - Parse returned `{ records: [...] }` (and also capture any records written during the handler run with actor `apps/{target_app_id}` as fallback), upsert `ingested_items` (`status: "delivered"`, `records_json`, `last_run_id`), and accumulate `created_records` on `source_runs`.
     - On handler error, mark `ingested_items.status = "failed"` with `error` + `last_item_json` (for retry) and increment `failed_count` without aborting the rest of the batch.
  4. For each `delete(external_id)`: look up `ingested_items`; if delivered, invoke `intake` with `type: "ingest.delete"` + `event.existing_records`, then mark `status = "deleted"`.
  5. Finalize `source_runs` (`succeeded` / `partial` / `failed`) and update `pipelines.last_run_time` / `last_run_status`.
- **Retry Failed (`POST /v1/pipelines/{id}:retryFailed`):**
  - Replays `ingested_items` where `status == "failed"` using stored `last_item_json` directly into the target app's `intake` handler without re-calling the external API.
- **1-Click Batch Undo (`POST /v1/pipelines/{id}/runs/{run_id}:undo`):**
  - Soft-deletes/reverts records created during `run_id` through `Store` (preserving `changes` audit trail and respecting post-import human edits with clear reporting), marks the run `"undone"`, and clears affected `ingested_items` so they can be re-imported if desired.
- **Scheduler Integration:**
  - Extend the hub's background scheduler loop (`crates/hub/src/runtime.rs` or `pipelines.rs`) to evaluate enabled `schedule`-triggered pipelines with per-pipeline concurrency lock (never running two overlapping syncs of the same pipeline).

### 4. Hub HTTP API Routes (`crates/hub/src/lib.rs`, `crates/hub/src/pipelines.rs`)
All admin-only (AEP conventions):
- Sources: `GET /v1/sources`, `GET /v1/sources/{id}`, `POST /v1/sources:previewInstall`, `POST /v1/sources:install`, `POST /v1/sources/{id}:uninstall`, `POST /v1/sources/{id}:rollback`
- Pipelines: `GET/POST /v1/pipelines`, `GET/PATCH/DELETE /v1/pipelines/{id}`, `PATCH /v1/pipelines/{id}/secrets`, `POST /v1/pipelines/{id}:startOAuth`, `GET /v1/pipelines/{id}/oauth-status`, `POST /v1/pipelines/{id}:disconnectOAuth`, `POST /v1/pipelines/{id}:preview`, `POST /v1/pipelines/{id}:sync`, `POST /v1/pipelines/{id}:retryFailed`, `GET /v1/pipelines/{id}/runs`, `POST /v1/pipelines/{id}/runs/{run_id}:undo`, `GET /v1/pipelines/{id}/items`

## Acceptance Criteria
- A Source plugin calling `homestead.net.fetch` to a host not in `capabilities.network.allow` (or resolving to a private IP) is blocked with a clear error before any request is sent.
- Source plugin JS cannot access `homestead.records`, `homestead.blobs.readText`, or raw secrets; auth headers are injected transparently by the host and OAuth2 tokens refresh automatically on expiry.
- `homestead.net.fetchToBlob` ingests both raw binary downloads and base64url-encoded JSON attachment payloads into content-addressed `blobs`.
- Re-running a pipeline skips unchanged `(pipeline_id, external_id, content_hash)` items, delivers changed items as `ingest.update` with `event.existing_records`, and delivers deletions as `ingest.delete`.
- `:preview` returns sample emitted items without mutating `source_state`, `ingested_items`, or target collections.
- `:retryFailed` replays failed deliveries cleanly, and `runs/{run_id}:undo` reverts records created by a sync batch cleanly.

## Tests
- Unit tests in `crates/hub/src/source_runtime.rs` verifying sandbox isolation (no `records` global), host allowlist enforcement, SSRF private-IP rejection, `fetchToBlob` raw + `base64url` JSON extraction, and preview mode cursor suppression.
- Integration tests in `crates/hub/tests/api.rs` against a local mock HTTP + OAuth2 server covering:
  - Source install → Pipeline creation → BYO OAuth2 token exchange & automatic refresh → `:preview` → `:sync` → target App `intake` handler execution.
  - Idempotent re-sync (0 duplicates), update delivery with `existing_records`, delete delivery, failure + `:retryFailed`, and 1-click `runs/{run_id}:undo`.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

# Task 19: Source Manifests, App Intake Declarations, Pipeline Ledger & Secret Sidecar

Status: Done
Depends on: [Task 10](./10-app-security-and-undo.md), [Task 15](./15-homestead-ai-service.md), [Task 18](./18-schema-lenses-and-unified-proposals.md)
Design reference: [`docs/ingestion.md`](../ingestion.md)

## Goal
Build the `homestead-core` data model, validation, secret isolation, Steward static checks, and Proposal support for **one-way Source plugins**, **App `intake` handlers**, and the **Hub Pipeline Ledger**—without adding any hardcoded domain tables to `crates/core`.

## Why
Every higher layer (Source runtime, folder watcher, Gmail connector, Console UI, and MCP source building) depends on an airtight core contract: Source manifests must strictly enforce one-way capabilities, secrets must never enter SQLite or `.hsbackup` snapshots, and the Hub Pipeline Ledger must track `(pipeline_id, external_id, content_hash, records)` so idempotency, updates, retries, and 1-click Undo work uniformly across every integration.

## Changes Required

### 1. Reserved Names & App `intake` Declaration (`crates/core/src/schema.rs`, `crates/core/src/app.rs`)
- **Reserved collection names (`crates/core/src/schema.rs`):**
  - Add `"sources"` and `"pipelines"` to `RESERVED_COLLECTION_NAMES`.
- **App manifest extension (`crates/core/src/app.rs`):**
  - Add `IntakeConfig { accepts: Vec<String> }` and optional `#[serde(default, skip_serializing_if = "Option::is_none")] pub intake: Option<IntakeConfig>` on `Handler`.
  - Validate that `accepts` is non-empty when present, each kind matches `[a-z][a-z0-9_-]{0,31}`, and no handler declares duplicate kinds.
  - Keep full backwards compatibility with all existing app manifests.

### 2. Source Manifest, Envelopes & Pipeline Storage (`crates/core/src/ingest.rs` — new module)
- **`SourceManifest` (`kind: "source"`):**
  - Fields: `manifest_version` (`1`), `kind` (`"source"`), `id`, `display_name`, `version` (semver), `description`, `capabilities`, `config: Vec<SourceConfigField>`, `emits: Vec<String>`, `triggers: Vec<SourceTrigger>`.
  - **`SourceCapabilities`:**
    - `network: Option<NetworkCapability>` (`allow: Vec<String>` — strict HTTPS hostnames only; reject wildcards `*`, schemes, paths, ports, IP literals, `localhost`, `.local`, `.internal`).
    - `auth: Option<SourceAuthSpec>` (`kind: "none" | "api_key" | "basic" | "oauth2"`, optional `provider`, `authorize_url`, `token_url`, `scopes`, `inject: { header, prefix }` or `{ query_param }`). Validate that `token_url` and `authorize_url` are HTTPS URLs and that `network.allow` is non-empty when `auth` is set.
    - `fs: Option<FsCapability>` (`mode: "read" | "read_and_archive"`).
    - `webhook: Option<WebhookCapability>` (`max_body_bytes`, default 25 MB, hard cap 50 MB).
  - **`SourceConfigField`:** `name`, `kind: "string" | "number" | "bool" | "enum" | "string_list"`, `label`, `description`, `required`, `default`, `values` (for enum).
  - **`SourceTrigger`:**
    - `schedule`: `every` (e.g. `"15m"`, `"1h"`, `"6h"`, `"24h"`) or 5-field `cron`, `handler` file path.
    - `watch`: `settle_ms` (default `1500`, bounds `250..=30000`), `handler` file path (requires `capabilities.fs`).
    - `webhook`: `handler` file path (requires `capabilities.webhook`).
  - Bundle validation: reuse `check_file_path`, size limits, canonical `bundle_sha256`, and Ed25519 signing from `crates/core/src/app.rs`.
- **`IngestItem` & `IngestBlob` Envelopes:**
  - `external_id` (1..=256 chars, required), `content_hash` (optional), `kind` (1..=32 chars, required), `occurred_time` (optional canonical RFC 3339), `title` (optional), `text` (optional, bounded e.g. 2 MB), `blobs: Vec<IngestBlob>` (`blob: "blobs/..."`, `role: "primary" | "attachment" | "original" | "thumbnail"`, `file_name`, `mime_type`), `data: Value` (JSON object), `group_key`, `source_url`, `hints: { tags, folder }`.
  - Provide deterministic `compute_content_hash()` helper when a plugin omits `content_hash`.
- **SQLite Tables (`SCHEMA` wired into `Store::open`):**
  - `sources` (`id`, `version`, `active`, `display_name`, `manifest_json`, `bundle_sha256`, `signature`, `install_time`, `installed_by`) + `source_files` (`source_id`, `version`, `path`, `content` — supporting versioned upgrades and instant rollback just like `apps` / `app_files`).
  - `pipelines` (`id` `pl_...`, `display_name`, `source_id`, `target_app_id`, `intake_handler_id`, `config_json`, `defaults_json`, `folder_path`, `enabled`, `drop_key_hash`, `schedule_override`, `create_time`, `update_time`, `last_run_time`, `last_run_status`).
  - `source_state` (`pipeline_id PRIMARY KEY`, `values_json`, `update_time` — isolated per-pipeline sync cursors, max 256 KB).
  - `source_runs` (`id` `sr_...`, `pipeline_id`, `trigger_kind`, `state: "running" | "succeeded" | "partial" | "failed" | "undone"`, `started_time`, `finished_time`, `imported_count`, `updated_count`, `skipped_count`, `deleted_count`, `failed_count`, `logs_json`, `error`, `created_records_json`).
  - `ingested_items` (`pipeline_id`, `external_id`, `content_hash`, `kind`, `status: "delivered" | "failed" | "deleted"`, `records_json`, `last_item_json`, `last_run_id`, `error`, `create_time`, `update_time`, `PRIMARY KEY (pipeline_id, external_id)`).
- **Secret Isolation Sidecar (`<db>.source-secrets`):**
  - Mirror `crates/core/src/ai.rs`’s `0o600` sidecar pattern (plus in-memory slot for `Store::open_in_memory()`).
  - Keyed by `pipeline_id`, storing `SourceSecrets` (`api_key`, `basic_username`, `basic_password`, `oauth_client_id`, `oauth_client_secret`, `oauth_access_token`, `oauth_refresh_token`, `oauth_expires_at`, `oauth_account_label`).
  - Strictly excluded from SQLite, API GET responses (redacted to `auth_status: { configured, connected, account_label, has_client_credentials }`), and `.hsbackup` exports (`crates/core/src/backup.rs`).

### 3. Steward Review & Unified Proposals (`crates/core/src/steward.rs`, `crates/core/src/proposal.rs`)
- **Steward Source Review (`steward::review_source`):**
  - Static JS scan on all source handler files: flag `eval` / `new Function`, opaque encoded blobs, URLs referencing hostnames outside `capabilities.network.allow`, and overly frequent schedules (every minute).
  - Always attach plain-language capability summary notes (hosts allowed, folder access, auth kind) and confirm zero household read access.
- **Unified Proposal Engine (`crates/core/src/proposal.rs`):**
  - Add `ProposalOp::InstallSource { files: BTreeMap<String, String> }` (with `SAVEPOINT` preview running `SourceManifest::validate` + `steward::review_source`, atomic apply installing/upgrading the source bundle, and reverse-order undo rolling back/uninstalling the source).

## Acceptance Criteria
- `SourceManifest` validation rejects wildcards, IP literals, localhost/LAN domains in `network.allow`, missing `fs` capability on `watch` triggers, and missing `webhook` capability on `webhook` triggers.
- `Handler.intake` validates cleanly on app manifests while all existing example manifests continue passing without changes.
- Source secrets persist in `<db>.source-secrets` with `0o600` permissions on Unix, never appear in SQLite or `.hsbackup` archives, and serialize redacted summaries only.
- `ProposalOp::InstallSource` previews cleanly inside a SQLite `SAVEPOINT`, applies atomically, and reverts cleanly.
- `ingested_items` tracks `(pipeline_id, external_id, content_hash, records)` accurately across create, update, failure, and delete transitions.

## Tests
- Unit tests in `crates/core/src/ingest.rs` for `SourceManifest` validation (valid & invalid hosts/triggers/auth/config), `IngestItem` validation & deterministic hashing, sidecar secret persistence & redaction, and `pipelines` / `source_runs` / `ingested_items` CRUD.
- Unit tests in `crates/core/src/app.rs` for `Handler.intake` validation.
- Unit tests in `crates/core/src/steward.rs` and `crates/core/src/proposal.rs` for `review_source` notes and `ProposalOp::InstallSource` preview/apply/revert.
- Backup test in `crates/core/src/backup.rs` confirming `<db>.source-secrets` is never included in `.hsbackup` exports.
- Run `cargo test` and `cargo clippy --all-targets -- -D warnings`.

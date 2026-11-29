# Task 23: Console UI for Sources & Pipelines, Dry-Run Preview & Registry Support

Status: Done
Depends on: [Task 22](./22-builtin-sources-folder-gmail-and-drop.md)
Design reference: [`docs/ingestion.md`](../ingestion.md), [`docs/app-registry-and-security.md`](../app-registry-and-security.md)

## Goal
Build the admin Console UI for managing **Sources & Pipelines** (guided setup with BYO Google OAuth2 / folder / Drop Key configuration, live 5-item dry-run preview, sync activity, retry, and 1-click Undo) and extend the **GitHub Registry & `homestead` CLI** so community and custom `kind: "source"` plugins publish, validate, and install identically to apps.

## Why
Ingestion pipelines only feel effortless when an admin can see in plain English what a Source can access (*"Only connects to `gmail.googleapis.com`; cannot read any of your Homestead data"*), preview 5 real items before turning continuous sync on, and inspect/undo sync runs without touching `curl`. Extending the registry & CLI ensures third-party API plugins share Homestead's pinned-SHA supply-chain guarantees from day one.

## Changes Required

### 1. Console UI (`web/src/console/`, compiled via `make web-console`)
- **Navigation (`web/src/console/components/ConsoleShell.tsx`, `web/src/console/App.tsx`):**
  - Add admin route `#/sources` (**Sources**) alongside Apps, Proposals, and Settings (using plain copy: *"Bring files, emails, and external feeds into your Homestead"* — never saying "hub").
- **Sources & Pipelines Overview (`web/src/console/views/SourcesView.tsx` — new view):**
  - Lists active pipelines with status badge (connected / paused / error), source → target app arrow (e.g., `Gmail → Documents`), last sync summary (*"2 min ago · 3 imported, 12 skipped"*), quick **Sync now** button, and enable/pause toggle.
  - Catalog drawer/tab for installing built-in or registry Source plugins (`folder-watcher`, `gmail`, `quick-drop`, and community sources), with a plain-English install preview card showing:
    - Exact external capability (allowlisted hostnames, local folder access, or inbound webhook)
    - Auth method required
    - Steward review notes
    - Clear trust statement: *"This source can only send new items in. It cannot read any of your Homestead data."*
- **Guided Pipeline Setup & Detail (`web/src/console/views/PipelineDetailView.tsx` — new view):**
  - **Step 1 — Pick Source & Target App:** Choose installed Source plugin and filter Target Apps to those declaring a matching `intake` handler (e.g. `Documents` for `"file"` / `"email"`), plus optional pipeline defaults (extra tags, default folder/collection).
  - **Step 2 — Configure Source:** Auto-rendered form from `SourceManifest.config` plus capability-specific setup panel:
    - **`fs`:** Directory path input with live validation (and macOS native folder picker bridge when available) + archive mode toggle.
    - **`oauth2` (BYO Google OAuth2 in v1):** Collapsible step-by-step guide for creating a personal Google Desktop OAuth Client ID (`gmail.readonly`), write-only Client ID / Secret inputs, **Connect with Google** button triggering `:startOAuth` + polling `oauth-status`, and connected status / Disconnect button.
    - **`api_key` / `basic`:** Write-only secret inputs showing `Configured` badge without ever revealing saved keys.
    - **`webhook`:** One-click **Generate / Rotate Drop Key** showing the secret once, plus copyable endpoint URL, `curl` example, and iOS Apple Shortcut instructions.
  - **Step 3 — Preview Before Turning On:** **Preview items** button calls `POST /v1/pipelines/{id}:preview` and renders up to 5 sample `IngestItem` cards (title, sender/filename, blob count, tags) without modifying any records or cursors.
  - **Run History & Failed Items Tab:** Table of recent `source_runs` with counts, expandable logs, **Retry failed** button (`:retryFailed`), and **Undo this import** button (`runs/{run_id}:undo`) with confirmation.
- **Proposals View (`web/src/console/views/ProposalDetailView.tsx`):**
  - Render `InstallSource` op cards showing source capabilities, allowlisted hosts, Steward notes, and the one-way guarantee alongside existing `InstallApp` / `AlterCollection` op cards.

### 2. GitHub Registry & CLI (`registry/`, `crates/core/src/registry.rs`, `crates/hub/src/registry.rs`, `crates/cli/src/registry.rs`, `.github/workflows/registry.yml`)
- Support `"kind": "source"` entries in `registry/sources/<id>.json` (or `registry/apps/<id>.json` with `kind: "source"`), included in generated `registry/index.json` with pinned `commit` SHA, canonical `bundle_sha256`, `emits`, and `capabilities_summary`.
- Add registry entries for the built-in `folder-watcher`, `gmail`, and `quick-drop` sources.
- Extend `homestead registry validate` and `homestead publish` (`crates/cli`) to recognize `kind: "source"`, run `SourceManifest::validate` + `steward::review_source`, and verify `bundle_sha256`.
- Extend hub registry routes (`POST /v1/registry/{id}:preview` and `:install`) to install `kind: "source"` entries cleanly via `sources:install`.

## Acceptance Criteria
- An admin can set up a Watched Folder pipeline, a BYO-OAuth Gmail pipeline, or a Quick Drop pipeline entirely from the Console UI, preview 5 real/mock items, enable syncing, inspect run history, retry failures, and undo a sync batch.
- Saved OAuth secrets, API keys, and Drop Keys are never echoed back into DOM or GET API payloads after creation.
- `homestead registry validate` passes with built-in source entries included, and CI enforces the same pinned-SHA + hash + Steward validation rules for `kind: "source"` bundles.
- `make web-build` compiles cleanly with zero TypeScript errors and updates `crates/hub/console/`.

## Tests
- TypeScript typecheck & build (`make web-build`).
- CLI & registry tests in `crates/cli/tests/cli.rs` for validating and publishing a `kind: "source"` bundle.
- Hub integration tests in `crates/hub/tests/api.rs` for `GET /v1/registry` + `:preview` + `:install` on a `kind: "source"` entry and `InstallSource` proposal preview rendering fields.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, `make web-build`, `make lint-js`, and `make registry-validate`.

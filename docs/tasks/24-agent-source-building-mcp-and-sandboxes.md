# Task 24: Agent & MCP Tooling for Building Custom API Source Plugins

Status: Done
Depends on: [Task 22](./22-builtin-sources-folder-gmail-and-drop.md), [Task 23](./23-pipelines-console-ui-and-registry.md)
Design reference: [`docs/ingestion.md`](../ingestion.md), [`docs/agents.md`](../agents.md)

## Goal
Give AI agents connected over MCP (Claude Code, Codex, Gemini, Cursor) and `homestead` CLI developers a complete, offline, sandboxed loop to **build, test with mock HTTP/folder fixtures, validate, and propose custom Source plugins** for any external API (Fastmail, SimpleFIN, Google Drive, ICS calendars, FHIR portals, etc.).

## Why
The real leverage of a plugin ingestion system is that you never wait on Homestead maintainers to support your niche bank, utility, email provider, or calendar—you can ask your agent *"Build a SimpleFIN / Fastmail / school-ICS source plugin for my Homestead"*, test it offline against realistic fixtures in a sandbox, verify end-to-end delivery into `Documents` (or any custom app), and approve the `InstallSource` proposal in one click.

## Changes Required

### 1. Sandbox Mock Harness for Sources (`crates/hub/src/sandboxes.rs`, `crates/hub/src/source_runtime.rs`)
- Allow installing Source bundles inside a sandbox (`POST /v1/sandboxes/{id}/sources:install`).
- Add a **deterministic offline mock mode** for Source execution inside sandboxes (`POST /v1/sandboxes/{id}/sources/{source_id}:test`):
  - Accepts `{ config, state?, trigger_kind?, mock_http?: [{ match_url, method?, status, headers?, body_text?, body_base64? }], mock_files?: [{ path, content_base64, mime_type? }], webhook_request?, deliver_to_app?: { app_id, intake_handler_id, defaults? } }`.
  - Inside sandboxes, `homestead.net.fetch` and `fetchToBlob` **never touch the real internet**—they match against `mock_http` fixtures (while still enforcing `capabilities.network.allow` and verifying `auth` injection rules!).
  - `homestead.fs.*` runs against an isolated temp directory populated from `mock_files` inside the sandbox.
  - Returns `{ emitted_items, deleted_ids, next_state, logs, error?, delivery_results? }`—and when `deliver_to_app` is set, runs the full Pipeline Ledger + target App `intake` handler inside the sandbox so the agent verifies the entire Source → App → Trigger chain end-to-end!

### 2. MCP Tools, Resources & Prompts (`crates/hub/src/mcp.rs`)
- **New MCP Tools:**
  - `list_sources`: lists installed source plugins, their capabilities/emits, apps declaring `intake` handlers (with accepted kinds), and active pipelines (non-secret metadata only—never credentials or tokens).
  - `validate_source`: validates a `kind: "source"` bundle and returns manifest errors + `steward::review_source` notes without mutating state.
  - `sandbox_install_source`: installs a source bundle in a sandbox.
  - `sandbox_test_source`: runs the source inside the sandbox with `mock_http` / `mock_files` / `webhook_request` and optional `deliver_to_app` verification.
  - `propose_source`: shorthand wrapper submitting `ProposalOp::InstallSource` via the unified Proposal engine (`propose` also accepts `install_source` ops directly).
- **Examples & Prompts:**
  - Extend `get_example` to return built-in source examples (`source:folder-watcher`, `source:gmail`, `source:quick-drop`) alongside app examples.
  - Add MCP prompt `build_source { service, goal }` walking the agent through inspecting target app intake kinds, authoring a minimal allowlisted `kind: "source"` bundle, testing pagination + cursors + dedupe with `mock_http` fixtures, validating zero Steward warnings, and proposing via `propose_source`.

### 3. CLI & Agent Documentation (`crates/cli/src/`, `docs/building.md`, `docs/agents.md`, `integrations/claude-code/`)
- Extend `homestead new <id> --kind source` (`crates/cli`) to scaffold a starter Source plugin bundle (`manifest.json`, `handlers/sync.js`, `AGENTS.md`).
- Extend `homestead dev` and `homestead deploy` to detect `kind: "source"` manifests and use the source sandbox/install/propose endpoints automatically.
- Update `docs/building.md`, `docs/agents.md`, and `integrations/claude-code/skills/build-app/` with a concise **Building Source Plugins** section covering the one-way airlock rules, `fetchToBlob` (`extract_json_base64`), idempotent `external_id`s, cursor storage, and fixture-based sandbox testing.

## Acceptance Criteria
- Sandboxed Source runs never make real outbound network requests or read files outside their sandbox temp dir, while still enforcing `capabilities.network.allow` and auth-spec validation against `mock_http`.
- An agent over MCP can go from `build_source` → `sandbox_install_source` → `sandbox_test_source` (including `deliver_to_app` into `Documents`!) → `validate_source` → `propose_source` → admin approval cleanly.
- `list_sources` never exposes secrets, tokens, or private household record contents to agents without read grants.
- `homestead new my-api --kind source` produces a valid, zero-Steward-warning starter bundle.

## Tests
- Integration tests in `crates/hub/tests/api.rs` covering:
  - MCP `list_sources`, `validate_source`, `sandbox_install_source`, `sandbox_test_source` (verifying `mock_http` allowlist enforcement, `fetchToBlob` fixture decoding, `next_state` cursor return, and end-to-end `deliver_to_app` into an installed sandbox app), and `propose_source` → approve.
  - Verification that sandboxed source calls to real external URLs without a matching fixture fail offline without opening a network socket.
- CLI test in `crates/cli/tests/cli.rs` for `homestead new --kind source` scaffolding and validation.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `make lint-js`.

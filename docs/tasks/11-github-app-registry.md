# Task 11: GitHub App Registry, CI Validator & Browse UI

Status: Pending
Depends on: [Task 09](./09-migrate-examples-console-and-docs.md), [Task 10](./10-app-security-and-undo.md)
Design reference: [`docs/app-registry-and-security.md`](../app-registry-and-security.md#2-github-based-app-registry-registry)

## Goal
Create the GitHub-based App Registry directly in this repository (`registry/`), automate PR validation & index building with GitHub Actions, build the Hub registry fetcher/verifier & Console **Browse apps** catalog, and add `homestead publish` to `crates/cli`.

## Why
A GitHub-based registry inside `rambleraptor/homestead2` requires zero server infrastructure, drives community PR activity, pins every bundle to an immutable commit SHA + `bundle_sha256`, and gives families a 1-click app catalog right inside their Homestead.

## Changes Required

### 1. Registry Directory & Seed Entries (`registry/`)
- Create `registry/apps/` with entries for the built-in examples:
  - `registry/apps/grocery-list.json`
  - `registry/apps/receipt-tagger.json`
  - `registry/apps/weekly-digest.json`
- Create `registry/advisories.json` (starts as `{"advisories": []}`).
- Create `registry/index.json` deterministically built from `registry/apps/*.json` + `registry/advisories.json`.
- Create `registry/README.md` with clear, concise PR submission instructions (for both bundled web apps and native mobile apps).

### 2. Registry Validation & Index Builder (`crates/cli` + `.github/workflows/registry.yml`)
- Add `homestead registry validate` and `homestead registry build-index` subcommands (or a workspace binary/CLI subcommand in `crates/cli`) using `homestead-core` directly:
  - Validates every `registry/apps/*.json` entry (ID rules, required fields, 40-char commit SHA for external bundles, `validate_registry_policy`).
  - Loads files for in-repo entries (and optionally fetches external GitHub zip/tarball at pinned `commit` SHA during CI), runs `Manifest::validate` + `steward::review`, and verifies `bundle_sha256` byte-for-byte!
  - Builds deterministic `registry/index.json` (sorted by `id`).
- Add `homestead publish <dir> --github <owner/repo> --commit <sha> [--category <cat>]` to `crates/cli`:
  - Validates the bundle locally, computes `bundle_sha256`, runs `steward::review` warnings, and prints/writes a ready-to-PR `registry/apps/<id>.json`.
- Add `.github/workflows/registry.yml`:
  - Runs on PRs and pushes touching `registry/` or `examples/`.
  - Runs `homestead registry validate` and checks that `registry/index.json` is up to date.

### 3. Hub Registry Client & API (`crates/hub/src/registry.rs`)
- Configurable registry sources stored in `settings` (`registry_sources`, defaulting to `["rambleraptor/homestead2"]`, editable in Settings so families can add custom/friend-group GitHub repos!).
- Endpoints (admins only):
  - `GET /v1/registry`: fetches & caches `index.json` (15-min TTL, graceful offline fallback to built-in `examples` if GitHub is unreachable), annotates each app with `installed_version`, `update_available`, and any matching `advisory`.
  - `POST /v1/registry/{id}:preview`: fetches the pinned bundle (from embedded examples for in-repo entries, or GitHub tarball at pinned `commit` SHA via HTTPS), **verifies `bundle_sha256`**, runs `preview_install` + `suggest_overlaps` + `steward::review`, and returns the preview payload!
  - `POST /v1/registry/{id}:install`: verifies `bundle_sha256` and installs with the admin's chosen `collection_resolutions`.
  - `GET /v1/homestead/registry-settings` & `PATCH /v1/homestead/registry-settings`: manage configured GitHub registry repositories.
- Support a test-only base URL override (just like `digitalocean_api_base`) so integration tests verify remote GitHub archive fetching, SHA-256 mismatch rejection, and advisory banners completely offline against a local mock HTTP server!

### 4. Console Browse Apps UI (`crates/hub/console/app.js`)
- Upgrade `#/apps` (`appsView`):
  - Show an **Update available** badge on installed apps when the registry has a newer version, and a prominent warning banner if any installed app matches a registry `advisory`.
  - Replace the basic "Starter apps" strip with a clean **Browse apps** catalog section:
    - Search input + category filter pills.
    - Cards showing display name, summary, `@author`, source repo (`owner/repo`), `Web app` vs `Phone app` label, collections it defines, and **Preview & Install** (for bundles, opening the full `installCard` with permissions, Steward notes, and schema-overlap choices!) or **Get app** links (for native apps).
- In `#/settings` (`settingsView`): add a compact **App registries** card showing `rambleraptor/homestead2` and letting admins add/remove extra GitHub registry repos.

## Acceptance Criteria
- `registry/index.json` validates cleanly against `registry/apps/*.json` and `examples/*` with exact `bundle_sha256` hashes.
- Installing an app from a mock remote registry fetches the pinned archive, rejects a tampered archive whose SHA-256 doesn't match, previews permissions/overlaps/Steward notes, and installs cleanly when SHA-256 matches.
- Registry advisories surface on matching installed app versions without deleting user data.
- `homestead publish` generates a valid `registry/apps/<id>.json` from a local app folder.

## Tests
- Unit tests in `crates/hub/src/registry.rs` for index parsing, advisory matching, version comparison, and GitHub archive extraction/path scoping.
- Integration tests in `crates/hub/tests/api.rs`:
  - `GET /v1/registry`, `POST /v1/registry/{id}:preview`, `POST /v1/registry/{id}:install` against a local mock GitHub server (both valid SHA-256 install and tampered SHA-256 rejection!).
  - Advisory matching and `update_available` detection.
  - CLI tests in `crates/cli/tests/cli.rs` for `homestead registry validate` and `homestead publish`.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

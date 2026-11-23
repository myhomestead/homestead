# Task 13: Guided First-Run Wizard, Auto-Detected Cloud Backups & Verification

Status: Pending
Depends on: [Task 11](./11-github-app-registry.md), [Task 12](./12-zero-api-key-agent-onboarding.md)
Design reference: [`docs/app-schemas-and-sdk.md`](../app-schemas-and-sdk.md)

## Goal
Turn Homestead's post-setup experience into a calm, skippable **4-step Guided Welcome Wizard** so a non-technical family goes from double-clicking the app to having off-site encrypted backups, useful apps, and family phones connected in under 5 minutes—with zero raw folder paths or guesswork.

## Why
Dropping a non-technical admin onto an empty dashboard with 4 separate settings links causes drop-off, and leaving encrypted backups on the same local disk means a dead laptop still loses family data.

## Changes Required

### 1. Auto-Detected Cloud Backup Folders & Backup Self-Test (`crates/hub/src/backups.rs`)
- Add `detect_cloud_folders() -> Vec<CloudFolder>` (with a mockable `HOME` override for tests):
  - Checks standard synced folder locations on macOS, Windows, and Linux:
    - **iCloud Drive:** `~/Library/Mobile Documents/com~apple~CloudDocs`
    - **Dropbox:** `~/Dropbox`
    - **Google Drive:** `~/Google Drive`, `~/Library/CloudStorage/GoogleDrive-*`
    - **OneDrive:** `~/OneDrive`, `~/Library/CloudStorage/OneDrive-*`
  - For each folder that exists on disk, returns `{ "name": "iCloud Drive", "path": "<base>/Homestead Backups" }`.
- Include `"suggested_folders": [...]` in `GET /v1/homestead/backup-settings` (admins only).
- Add **`POST /v1/homestead:verifyBackup`** (admins only):
  - Accepts `{ "recovery_key": "..." }` (optional: if omitted, verifies the latest backup file exists, is readable, has valid encrypted header & non-zero size; if `recovery_key` is provided, performs an in-memory decryption & SQLite integrity check of the latest backup file without touching the live database!).
  - Returns `{ "ok": true, "backup_name": "...", "size_bytes": ..., "decrypted_ok": bool, "detail": "..." }`.

### 2. Guided 4-Step Welcome Wizard (`crates/hub/console/app.js`)
Replace the single-screen `welcomeView()` with a clean, skippable 4-step stepper (stored in `localStorage` so refreshing keeps your place, and a *"Skip to Home"* link on every step):
1. **Step 1 — Emergency Recovery Key:** Same printable emergency sheet + confirmation checkbox (already built).
2. **Step 2 — Automatic Off-Site Backups:**
   - Calls `GET /v1/homestead/backup-settings`.
   - Shows 1-click cards for any detected synced folders (e.g. **"Back up to iCloud Drive"**, **"Back up to Dropbox"**), calling `PATCH /v1/homestead/backup-settings` + running an initial `POST /v1/homestead:backup`.
   - Keeps a clean fallback ("Keep backups on this computer for now" or custom folder).
3. **Step 3 — Pick Your First Apps:**
   - Calls `GET /v1/registry` (offline fallback to built-in apps).
   - Shows clean cards with 1-click **Install** buttons so the Homestead immediately has useful apps before inviting anyone!
4. **Step 4 — Connect Phones & Invite Family:**
   - Shows Home Wi-Fi status if available (`state.homestead.lan_origin`), plus 1-click links to Tailscale (if detected) or pasting a friend's `homestead-relay://` link.
   - Inline **"Add a family member"** mini-form that creates a person and immediately displays their scannable QR code right in the wizard!

### 3. Settings & Front-Door Polish (`crates/hub/console/app.js`)
- In `#/settings` (**Backups** card):
  - Show 1-click **"Use iCloud Drive / Dropbox / OneDrive"** buttons whenever `suggested_folders` are detected.
  - Add a **"Test latest backup"** button calling `POST /v1/homestead:verifyBackup` with a clear green/amber result banner.
- In `#/front-door`:
  - Provide a direct Cloudflare API token creation link with a concise 3-step checklist, and show a friendly *"Waiting for DNS to finish propagating (usually 30–60 seconds)…"* hint if `:test` fails right after setup.

## Acceptance Criteria
- `GET /v1/homestead/backup-settings` detects existing cloud-sync folders cleanly without creating them until the user clicks to use one.
- `POST /v1/homestead:verifyBackup` verifies a real encrypted backup file in memory (and reports a clear error if the recovery key is wrong or the file is corrupted).
- Walking through the 4-step Welcome Wizard works cleanly end-to-end with zero dead ends, and every step is skippable.

## Tests
- Unit tests in `crates/hub/src/backups.rs` for `detect_cloud_folders` using a temp directory tree.
- Integration tests in `crates/hub/tests/api.rs` for `POST /v1/homestead:verifyBackup` (valid backup + right key, wrong key rejected, missing backup handled cleanly).
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

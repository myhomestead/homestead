# Task 20: Universal Household Inbox & Local Watched Folder

Status: Done
Depends on: [Task 15](./15-homestead-ai-service.md), [Task 16](./16-app-ai-sdk-streaming-and-runtime.md), [Task 19](./19-global-search-and-assistant-mcp.md)

## Goal
Eliminate manual data-entry friction with a **platform-level, schema-agnostic Universal Household Inbox** where any installed app can participate declaratively:
1. **Declarative `inbox` handlers in `manifest.json`:** Apps opt in by attaching an `inbox` descriptor (`description`, optional `mime_types`, `examples`) to a QuickJS handler — zero hardcoded domain types in the platform.
2. **Unified `POST /v1/inbox` pipeline & AI router:** Accept text, URLs, or uploaded files (`blobs`), route to the **single best-matching app** using `homestead.ai` (with deterministic MIME / `#hint` fallback when AI is off):
   - **High confidence:** auto-file immediately by running the matched app's `inbox` handler, recording `created_records` so **1-click Undo** soft-deletes them cleanly.
   - **Low confidence or AI off:** hold in `needs_review` so a family member picks the target app in 1 tap.
   - Downstream Bridges and Triggers (e.g., `documents → receipts`) fire automatically through `Store`.
3. **Local Watched Folder:** Optional background directory watcher (e.g. `~/Documents/Homestead Inbox`) that deduplicates files by SHA-256, ingests them through the Inbox pipeline, and moves processed files into a `Processed/` subfolder.
4. **Home Screen Drop-Zone & iOS Shortcut Support:** Quick-capture input + drag-and-drop on the Home Screen, a compact "Needs sorting / Recent Inbox" queue with 1-tap routing & Undo, and an iOS Share Sheet / Apple Shortcut endpoint guide.

## Why
Personal apps die when every bill, receipt, or recipe requires picking an app and filling out a form. A single household drop-slot powered by local-first AI turns Homestead into a passive "Home Assistant for family paperwork and daily life," while letting any newly installed or vibe-coded app plug into the same capture funnel automatically.

## Architecture & Changes Required

### 1. Manifest Extension (`crates/core/src/app.rs`)
- Add optional `inbox: Option<InboxTrigger>` on `Handler`:
  ```rust
  #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
  #[serde(deny_unknown_fields)]
  pub struct InboxTrigger {
      /// Plain-English description of what incoming items this handler accepts.
      pub description: String,
      /// Optional MIME type prefixes/globs, e.g. ["application/pdf", "image/*"].
      #[serde(default)]
      pub mime_types: Vec<String>,
      /// Optional short example phrases/filenames to guide AI routing.
      #[serde(default)]
      pub examples: Vec<String>,
  }
  ```
- Validate description length (1–400 chars), mime_type format, and max 10 examples.

### 2. Inbox Persistence (`crates/core/src/inbox.rs`, `crates/core/src/store.rs`)
- Add platform table `inbox_items` (ephemeral routing queue, not a domain collection):
  - `id` (`ib...`), `source` (`web` | `watched_folder` | `shortcut` | `api`), `text`, `blob` (optional `blobs/...`), `mime_type`, `file_name`, `hint` (optional explicit app id or `#tag`), `submitted_by`, `status` (`pending` | `routed` | `needs_review` | `dismissed` | `undone` | `failed`), `routed_app`, `routed_handler`, `confidence`, `reason`, `created_records` (JSON array of record paths created by the handler), `error`, `create_time`, `update_time`.
- Track ingested watched-folder SHA-256 hashes (in `inbox_watched_hashes` or via `inbox_items` + `blobs`) so files are never double-ingested.
- Store watched-folder config in hub settings (`inbox_settings`: `{ watched_folder_enabled: bool, watched_folder_path: String, auto_route_threshold: f64 }`, default threshold `0.72`).

### 3. Routing Engine & HTTP API (`crates/hub/src/inbox.rs`, `crates/hub/src/runtime.rs`, `crates/hub/src/lib.rs`)
- HTTP routes (AEP-aligned):
  - `POST /v1/inbox` — accepts JSON `{ text?, blob?, file_name?, mime_type?, hint?, source? }` OR `multipart/form-data` / raw upload convenience; stores any attached file as a `blob`, creates the `inbox_items` row, and runs the router.
  - `GET /v1/inbox` — lists recent inbox items (filterable by `status`).
  - `POST /v1/inbox/{id}:route` — manually route (or re-route) an item to `{ app_id, handler_id? }`.
  - `POST /v1/inbox/{id}:undo` — soft-deletes all `created_records` created by that inbox routing and sets status to `undone` (or back to `needs_review`).
  - `POST /v1/inbox/{id}:dismiss` — marks an item dismissed.
  - `GET /v1/inbox/handlers` — lists all installed apps that declare an `inbox` handler (for UI 1-tap routing buttons).
  - `GET/PATCH /v1/homestead/inbox-settings` — configure the local Watched Folder path & auto-route threshold (admin-only).
- Routing logic:
  1. Collect all installed apps with an `inbox` handler.
  2. If `hint` explicitly names an installed app id, route directly with confidence `1.0`.
  3. Else if only 1 app matches the item's MIME type (or 1 inbox-capable app is installed and matches), route with deterministic confidence (`0.85`).
  4. Else if `homestead.ai` is available (`fast` or `vision` tier), call structured classification (`{ app_id, confidence, reason }`) passing the candidate apps' `description`, `mime_types`, and `examples` (plus the item's `text`, `file_name`, `mime_type`, and optional image `blob` when `vision` is available).
  5. If `confidence >= auto_route_threshold`, invoke the matched app's QuickJS `inbox` handler with `event.input = { inbox_id, text, blob, file_name, mime_type, source, submitted_by }`. Record every record path created during that handler run in `created_records` (tracked via `Store` change cursor before/after the run) so 1-click Undo works automatically!
  6. Otherwise mark `needs_review` with the top suggestion + reason.

### 4. Local Watched Folder Task (`crates/hub/src/inbox.rs`)
- Background tokio task polling every 5 seconds when `watched_folder_enabled` is true and `watched_folder_path` exists.
- Ignores hidden dotfiles (`.DS_Store`), partial/temp files (`.tmp`, `.part`, `.crdownload`), and the `Processed/` subdirectory.
- Reads file bytes, uploads as a `household` blob, runs `POST /v1/inbox` pipeline with `source = "watched_folder"`, and moves the original file cleanly into `<watched_folder>/Processed/<filename>` (appending a short suffix on filename collision so originals are never overwritten).

### 5. Home Screen UI (`web/src/console/views/HomeScreenView.tsx`, `web/src/console/components/InboxBar.tsx`)
- Add a clean **Drop anything / Quick capture** bar at the top of the Home Screen:
  - Drag-and-drop file(s), click to attach photo/PDF, or type text/URL and hit Enter.
  - Shows instant status feedback (*"Filed into Grocery List · Undo"* or *"Needs sorting → [Documents] [Recipes] [Grocery List]"*).
- Add a compact collapsible **Inbox activity** drawer showing `needs_review` items (with 1-tap app buttons) and recently auto-filed items (with 1-click Undo).

## Acceptance Criteria
- [ ] `Manifest` accepts and validates `handlers[].inbox` cleanly.
- [ ] `POST /v1/inbox` routes via explicit hint, deterministic MIME match, and `homestead.ai` classification; records `created_records` and supports 1-click `:undo`.
- [ ] Low-confidence or AI-off items land in `needs_review` and can be routed via `:route`.
- [ ] Local Watched Folder ingests new files, deduplicates by SHA-256, and moves processed files to `Processed/`.
- [ ] Home Screen has the drop-zone quick-capture bar and 1-tap sorting / Undo UI.
- [ ] Automated tests cover manifest validation, routing, handler invocation, undo, and watched folder processing.

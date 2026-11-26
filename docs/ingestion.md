# Design: One-Way Plugin Ingestion Pipelines

Status: Implemented (see [`docs/tasks/README.md`](./tasks/README.md), Tasks 19–29).

## 1. Why a Plugin Ingestion System?

Homestead apps are intentionally **100% network- and filesystem-isolated** so AI-written and community apps can never exfiltrate sensitive family records (`docs/app-registry-and-security.md`). Just as Homestead brokers LLM access centrally through `homestead.ai` (`docs/app-ai-service.md`), Homestead brokers **outside data ingestion** centrally through **one-way Source plugins and Pipelines**.

This gives Homestead three capabilities that do not exist together anywhere else:
1. **Strict one-way security containment:** A **Source plugin** can talk *only* to its declared external allowlist (or a single admin-picked local folder) and emit data **inward**—it has **zero read access** to your household's existing records or blobs, and never sees raw OAuth tokens or API keys.
2. **Complete decoupling between Sources and Apps:** Source plugins (`gmail`, `folder-watcher`, `quick-drop`, or any custom API connector built by a user or AI agent) emit a universal `IngestItem` envelope. Target apps (starting with `Documents`) declare an **`intake`** handler and automatically work with every compatible source plugin without any source-specific code.
3. **Vault + reactive ecosystem:** Data enters once, is deduplicated and preprocessed by the hub (HEIC normalization, PDF text extraction, thumbnails), and flows into `Documents`—which in turn triggers downstream zero-network apps (`Receipts`, and future `Tax Prep`, `Warranties`, `Home Maintenance`, etc.).

---

## 2. Security Boundary: Sources vs. Apps

| Capability | **Apps** (`kind: "bundle"`) | **Source Plugins** (`kind: "source"`) |
| --- | --- | --- |
| Outbound network | **None** | **Allowlisted HTTPS hosts only** (`capabilities.network.allow`) |
| Local filesystem | **None** | **Single admin-picked folder jail** (`capabilities.fs`), optional `archive` inside jail |
| Inbound push | **None** | **Scoped write-only Drop Key webhook** (`capabilities.webhook`) |
| External credentials | **None** | **Hub-managed (`<db>.source-secrets`, `0o600`, excluded from backups)**; injected into allowlisted requests by Rust host—JS never sees raw secrets |
| Read household records / blobs | Scoped via `permissions` & bindings | **None** (`homestead.records.*`, `homestead.links.*`, `homestead.blobs.read*`, `homestead.ai.*` do not exist in the Source runtime) |
| Private state | `homestead.state` (app settings) | `homestead.state` (sync cursors only, e.g. Gmail `historyId`) |
| Side effects into Homestead | CRUD through `Store` | **`homestead.ingest.emit(item)` / `delete(external_id)`** through the Hub Pipeline Ledger |

---

## 3. Source Plugin Manifest (`kind: "source"`)

Source plugins use the same bundle format, Ed25519 signing, GitHub registry, Steward static analysis, MCP sandbox testing, and Proposal approval lifecycle as bundled web apps.

```json
{
  "manifest_version": 1,
  "kind": "source",
  "id": "gmail",
  "display_name": "Gmail",
  "version": "1.0.0",
  "description": "Imports emails and attachments matching a Gmail search query or label.",
  "capabilities": {
    "network": {
      "allow": ["gmail.googleapis.com"]
    },
    "auth": {
      "kind": "oauth2",
      "provider": "google",
      "authorize_url": "https://accounts.google.com/o/oauth2/v2/auth",
      "token_url": "https://oauth2.googleapis.com/token",
      "scopes": ["https://www.googleapis.com/auth/gmail.readonly"],
      "inject": { "header": "Authorization", "prefix": "Bearer " }
    }
  },
  "config": [
    { "name": "query", "kind": "string", "default": "label:Homestead", "label": "Gmail search query" },
    { "name": "lookback_days", "kind": "number", "default": 30, "label": "Initial backfill (days)" },
    { "name": "include_body_without_attachments", "kind": "bool", "default": true, "label": "Import emails without attachments" }
  ],
  "emits": ["email", "file"],
  "triggers": [
    { "kind": "schedule", "every": "15m", "handler": "handlers/sync.js" }
  ]
}
```

### Supported Capabilities (v1)
1. **`network` + `auth` (`none` | `api_key` | `basic` | `oauth2`):**
   - Covers Gmail API (BYO Google OAuth2 in v1), Outlook/Graph, Fastmail JMAP, Google Drive, Dropbox, SimpleFIN, ICS calendars, FHIR portals, RSS, and arbitrary REST/GraphQL APIs.
   - `network.allow` requires explicit HTTPS hostnames (no wildcards, no raw IP literals, no loopback/LAN hosts; SSRF checks also reject resolved private IP ranges at connect time).
2. **`fs` (`mode: "read"` | `"read_and_archive"`):**
   - Bound per pipeline to one admin-chosen directory.
   - Triggers on OS filesystem events (`watch` with configurable `settle_ms` write debounce) plus startup/periodic catch-up sweeps.
   - Strict path jail: canonicalizes paths and rejects traversal (`..`) or symlinks pointing outside the configured root.
3. **`webhook` (Write-Only Drop Keys):**
   - Mints a per-pipeline write-only token (`hsd_...`, SHA-256 hashed in SQLite) accepted *only* on `POST /v1/ingest/{pipeline_id}`.
   - Powers iOS Share Sheet / Apple Shortcuts, browser clippers, and email-forwarding webhooks.

---

## 4. Universal `IngestItem` Envelope

`crates/core` never hardcodes domain tables for ingestion. The hub validates only the generic outer envelope and lets `kind` remain an open string with well-known conventions (`"file"`, `"email"`, `"link"`, `"transaction"`, `"event"`, `"metric"`).

```json
{
  "external_id": "gmail:msg_18f3a92c",
  "content_hash": "sha256:9f86d081...",
  "kind": "email",
  "occurred_time": "2026-11-24T18:12:00Z",
  "title": "Your Dental Receipt - Smile Care",
  "text": "Thank you for your payment of $142.00...",
  "blobs": [
    { "blob": "blobs/bl_a1b2c3d4", "role": "original", "file_name": "email.html", "mime_type": "text/html" },
    { "blob": "blobs/bl_e5f6a7b8", "role": "attachment", "file_name": "receipt.pdf", "mime_type": "application/pdf" }
  ],
  "data": {
    "from": "billing@smilecare.example",
    "to": ["alex@example.com"],
    "subject": "Your Dental Receipt - Smile Care",
    "labels": ["Homestead", "Medical"]
  },
  "group_key": "gmail:thread_9a44",
  "source_url": "https://mail.google.com/mail/u/0/#all/18f3a92c",
  "hints": {
    "tags": ["Medical"],
    "folder": "2026"
  }
}
```

---

## 5. Source Runtime Host API (QuickJS)

Every source execution runs in a fresh QuickJS isolate (64 MB RAM, 10s JS CPU guard, separate network/disk I/O timeouts):

- **`homestead.net.fetch(url, { method?, headers?, query?, body? })`** — allowlisted HTTPS + hub-injected auth.
- **`homestead.net.fetchToBlob(url, { method?, headers?, mime_type?, file_name?, extract_json_base64?: { path, encoding } })`** — streams raw binary downloads *or* decodes base64/base64url JSON fields (required for Gmail and Microsoft Graph attachments) directly in Rust into content-addressed `blobs`, never loading megabytes into QuickJS memory.
- **`homestead.fs.list(subpath?)`**, **`homestead.fs.importToBlob(rel_path)`**, **`homestead.fs.archive(rel_path, dest_subfolder?)`** — only when `fs` is granted.
- **`homestead.blobs.putText(content, { mime_type, file_name? })`** — write-only blob creation (e.g., saving email HTML/text snapshots).
- **`homestead.state.get()`**, **`homestead.state.update(patch)`** — plugin-private cursor storage (no-op during dry-run previews).
- **`homestead.ingest.emit(item)`**, **`homestead.ingest.delete(external_id)`** — emits items to the Hub Pipeline Ledger.
- **`homestead.log(...)`** — run log output.

---

## 6. Pipelines, Hub Ledger & App `intake` Handlers

A **Pipeline** connects one configured **Source** instance to one target **App**'s `intake` handler, plus user-owned defaults (extra tags, target folder/collection, enabled flag, schedule override).

```text
[Source Plugin]               [Hub Pipeline Ledger]                [Target App]
 • folder-watcher      ──►    1. Dedupe (pipeline_id, external_id) ──► Documents (intake.js)
 • gmail               ──►       + content_hash diffing                  ├──► Receipts (trigger)
 • quick-drop          ──►    2. Blob preprocessing (HEIC, PDF text,     └──► Future apps...
 • custom API plugins  ──►       thumbnails, HTML text)
                              3. Deliver create/update/delete +
                                 event.existing_records
                              4. Track run stats, Retry, 1-Click Undo
```

### App `intake` Declaration (`manifest.json`)
Apps extend their existing `handlers` array with an optional `intake` config:
```json
"handlers": [
  {
    "id": "intake",
    "file": "handlers/intake.js",
    "intake": { "accepts": ["file", "email"] }
  }
]
```

### Hub-Tracked `existing_records`
When `intake.js` handles `ingest.create`, it returns `{ records: ["documents/dc_..."] }`. The hub stores those paths in `ingested_items` alongside `(pipeline_id, external_id, content_hash)`. On subsequent updates or deletes for that `external_id`, the hub passes `event.existing_records` directly into `intake.js`—eliminating custom sync bookkeeping in every app while powering **Provenance**, **1-Click Retry**, and **1-Click Batch Undo**.

---

## 7. Implementation Plan

Broken into 11 sequential tasks in [`docs/tasks/`](./tasks/README.md):

**Phase 1 — Ingestion Platform & Flagship Documents Core (Tasks 19–25):**
- **Task 19:** Core source manifests, app intake declarations, pipeline ledger & secret sidecar
- **Task 20:** One-way source runtime (`net`, BYO OAuth2, `fetchToBlob`) & pipeline delivery engine
- **Task 21:** Sandboxed folder watcher (`fs`), write-only webhooks & hub blob preprocessing
- **Task 22:** Built-in source plugins (`folder-watcher`, `gmail`, `quick-drop`)
- **Task 23:** Console UI for Sources & Pipelines, dry-run preview & registry/CLI support
- **Task 24:** Agent & MCP tooling for building and sandbox-testing custom API source plugins
- **Task 25:** Flagship `Documents` app upgrade (universal intake, FTS5 full-text search, review queue, threads & CPA guest packets)

**Phase 2 — Flagship Documents Differentiators & Vault Ergonomics (Tasks 26–29):**
- **Task 26:** Scanned PDF OCR, split/merge scans & mobile quick-access wallet
- **Task 27:** Deadline & renewal radar, year-over-year expected checklists & household filing rules
- **Task 28:** Auto-linked case files, Steward near-duplicate merging & "Build an app from these docs"
- **Task 29:** Hybrid semantic search (`embed` tier) & human-readable 20-year archive export

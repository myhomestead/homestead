# Task 15: Homestead-Wide AI Service, Capability Tiers, Privacy Locks & Quotas

Status: Pending
Depends on: [Task 10](./10-app-security-and-undo.md), [Task 12](./12-zero-api-key-agent-onboarding.md)
Design reference: [`docs/app-ai-service.md`](../app-ai-service.md)

## Goal
Promote AI model configuration from Steward-only (`steward-settings.model`) into a first-class, Homestead-wide **AI Service** (`/v1/homestead/ai-settings`) with logical capability tiers (`fast`, `smart`, `vision`), local-first zero-API-key auto-detection, optional BYO cloud providers, `ai:use` / `ai:vision` app scopes, per-app `local_only` privacy locks, daily quotas, audit logging, and deterministic sandbox stubs.

## Why
Apps in Homestead run in a strict no-network sandbox and must never hold API keys or talk to external LLM endpoints directly. Centralizing AI in the hub lets a family configure a local model (Ollama / LM Studio) or optional cloud API key once—while giving admins transparent privacy controls (like locking a Document Scanner to local-only models) and per-app budgets before exposing AI to apps in Task 16.

## Changes Required

### 1. Core Schema, Scopes, Policy & Quota Storage (`crates/core/src/`)
- **Scopes (`crates/core/src/scope.rs` or auth/manifest scope parser):**
  - Add `ai:use` (text/structured generation on `fast` and `smart` tiers) and `ai:vision` (passing `blobs/{id}` to `vision` tier; requires `blobs:read` to be held by the caller).
  - Support optional `ai` metadata block in app manifests and native OAuth registration (`required: bool`, `tiers: Vec<String>`, `default_local_only: bool`, `reason: Option<String>`).
- **AI Settings & Per-App Policy Storage (`crates/core/src/ai.rs` — new module):**
  - Homestead-wide settings stored via `Store` (auditable, non-secret fields in SQLite; provider API keys stored in the existing secret/config store and redacted from API responses as `has_api_key: bool`):
    - `mode`: `"off"` | `"local"` | `"cloud"` | `"hybrid"`
    - `local_provider`: `{ kind: "ollama" | "lm_studio" | "openai_compat", base_url }`
    - `cloud_provider`: optional `{ kind: "anthropic" | "openai" | "gemini", base_url?, api_key_configured }`
    - `tiers`: mapping for `fast`, `smart`, `vision` → `{ provider: "off" | "local" | "cloud", model: String }`
    - `default_daily_calls_local` (default `100`), `default_daily_calls_cloud` (default `50`), `default_daily_tokens_cloud` (default `200000`)
  - Per-app AI policy table (`app_ai_policies`):
    - `app_id TEXT PRIMARY KEY`
    - `local_only INTEGER NOT NULL DEFAULT 0` (initialized from manifest `ai.default_local_only`)
    - `daily_call_limit INTEGER` (nullable override)
    - `daily_token_limit INTEGER` (nullable override)
    - `update_time TEXT NOT NULL`
  - Daily usage ledger (`ai_usage_daily`):
    - `(app_id, utc_date)` primary key with `call_count`, `input_tokens`, `output_tokens`, `update_time`.
    - Atomic check-and-increment helper returning remaining quota or typed `QuotaExceeded` error.
- **Backwards-compatible Steward migration:**
  - On startup, if `ai-settings` is unconfigured and legacy `steward-settings.model` is configured (`this-computer` or `anthropic`), migrate it into `ai-settings` automatically (`fast` tier) so existing setups keep working seamlessly.

### 2. Hub AI Service & Provider Adapters (`crates/hub/src/ai.rs` — new module)
- **`AiService` abstraction:**
  - `capabilities_for(app_id, scopes) -> AiCapabilities`: computes `available`, per-tier booleans (`fast`, `smart`, `vision`) respecting `local_only` and scopes, `local_only`, and `remaining_today`.
  - `generate(ctx, req) -> Result<AiResponse>`:
    - Enforces `ai:use` (and `ai:vision` + `blobs:read` when `req.blobs` is non-empty).
    - Enforces per-app `local_only`: if the resolved tier points to a `cloud` provider and `local_only` is true, returns `AiError::LocalOnlyBlocked` (never silently falls back to cloud).
    - Enforces daily call/token budgets before dispatching and updates actual token usage after completion.
    - Resolves `blobs: Vec<String>` directly from the hub's blob store (validating allowed image/PDF MIME types and a strict max blob size, e.g., 10 MB per blob, max 4 blobs per call).
    - Enforces structured JSON output when `req.schema` is present: requests JSON/structured output from the provider, parses and validates against the JSON schema subset (`object`, `array`, `string`, `number`, `integer`, `boolean`, `enum`, `required`, `properties`), and performs at most 1 automatic repair retry on invalid JSON.
    - Records every call in `access_log` (`actor`, `tier`, `provider_kind`, `blob_count`, `input_tokens`, `output_tokens`, `latency_ms`, `outcome`).
- **Provider Adapters (all with injectable base URLs for local mock tests):**
  - **Local OpenAI-compatible / Ollama adapter** (covers Ollama, LM Studio, and local OpenAI-compatible servers; supports text, JSON schema, vision images, and SSE streaming).
  - **Anthropic Messages adapter** (supports text, structured JSON, vision images/PDFs, and SSE streaming).
  - **OpenAI / Gemini OpenAI-compatible adapter** (optional cloud provider support).
- **Deterministic Sandbox Stub Generator:**
  - Generates deterministic, schema-conforming JSON from `req.schema` (e.g., first enum value, `"sample_<field>"`, `0`, `false`, 1-element arrays) or predictable text when no schema is provided, tagged `provider_kind: "sandbox_stub"`.
- **Steward Reuse (`crates/hub/src/steward.rs`):**
  - Route Steward's duplicate-merge wording helper through `AiService` (`fast` tier) instead of its own direct HTTP LLM client.

### 3. Hub HTTP API (`crates/hub/src/lib.rs`)
- `GET /v1/homestead/ai-settings` (admin only; redacts API key to `has_api_key: bool`).
- `PATCH /v1/homestead/ai-settings` (admin only; validates tier assignments and updates settings).
- `GET /v1/homestead/ai-models` (admin only; unifies/extends Task 12's local Ollama/LM Studio auto-detection, tagging models with inferred vision capability where available).
- `POST /v1/homestead/ai-settings:test` (admin only; sends a tiny health prompt to a selected tier and returns latency + ok/error).
- `PATCH /v1/apps/{id}/ai-policy` (admin only; updates `local_only`, `daily_call_limit`, `daily_token_limit`).

### 4. Console UI (`crates/hub/console/app.js`)
- **Settings → AI Models card** (replaces the old Steward-only model picker):
  - Local-first UI: displays auto-detected Ollama / LM Studio models with 1-click tier pickers (`Fast`, `Smart`, `Vision`) and *"Test"* button.
  - Collapsed `<details>` for optional cloud API key (*"Advanced: use a cloud AI provider"* — Anthropic / OpenAI / Gemini).
  - Clear plain-language copy explaining that your AI assistant (Claude/ChatGPT via MCP) works without this, and this setting powers smart features inside your apps.
- **App Install Preview & Installed App Details:**
  - Plain-English explanation of `ai:use` / `ai:vision` and where prompts go (*"Runs privately on this computer"* vs. *"Uses your configured cloud provider — never sent to the app developer"*).
  - Warning banner if an app marks `ai.required: true` while AI is `off`.
  - Per-app **"Keep AI on this computer only (local-only)"** toggle and daily usage/limit display.

## Acceptance Criteria
- Admins can configure local (mock Ollama/LM Studio) or cloud (mock Anthropic/OpenAI) models per capability tier (`fast`, `smart`, `vision`) via `/v1/homestead/ai-settings`, and API keys are never returned in GET responses or backups.
- An app with `local_only = true` is strictly blocked (`LocalOnlyBlocked`) when a tier routes to a cloud provider, and succeeds when routed to a local provider.
- Calling `AiService::generate` with `blobs` fails unless the caller has both `ai:vision` and `blobs:read`, and resolves bytes directly from the hub's blob store.
- Daily call and token budgets enforce hard caps cleanly and log every invocation to `access_log`.
- Sandbox stub mode returns valid, deterministic JSON conforming to any supplied `schema` without touching the network.
- Steward merge summaries route through the shared `AiService` without regressions.

## Tests
- Unit tests in `crates/core/src/ai.rs` for settings persistence, legacy `steward-settings` migration, `local_only` policies, and daily quota enforcement/reset.
- Unit tests in `crates/hub/src/ai.rs` for schema validation, repair retry, deterministic sandbox stub generation, and `local_only` enforcement.
- Hub integration tests in `crates/hub/tests/api.rs` against local mock Ollama and mock Anthropic HTTP servers covering tier routing, blob vision resolution, scope checks (`ai:use`, `ai:vision`, `blobs:read`), quota 429s, and `access_log` recording.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check crates/hub/console/app.js`.

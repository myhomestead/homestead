# Task 16: App AI Runtime (`homestead.ai`), Streaming HTTP/SDK/Native APIs & Example Integration

Status: Pending
Depends on: [Task 07](./07-web-sdk-and-ui-kit.md), [Task 08](./08-native-client-parity.md), [Task 15](./15-homestead-ai-service.md)
Design reference: [`docs/app-ai-service.md`](../app-ai-service.md)

## Goal
Expose the Homestead AI Service from Task 15 to all three app surfaces—**QuickJS handlers**, **bundled web app pages**, and **native mobile/desktop apps**—while upgrading `crates/hub/src/runtime.rs` so slow local LLM/vision calls never time out prematurely or block other triggers.

## Why
Background triggers (like OCR-ing a newly uploaded receipt or categorizing a new grocery item) need `homestead.ai.*` inside QuickJS without stuffing 10 MB base64 blobs into the JS heap or stalling the handler queue for 20 seconds. Interactive UIs (web pages and native iOS/Android apps) need `POST /v1/ai:generate` with SSE streaming and typed SDK helpers.

## Changes Required

### 1. QuickJS Runtime Concurrency, I/O Timeouts & `homestead.ai.*` (`crates/hub/src/runtime.rs`)
- **Bounded concurrent worker pool:**
  - Replace the single serialized handler worker with a bounded worker pool (default 4 workers, configurable for tests) so a slow local `vision` / `smart` AI call in one background trigger does not block interactive `from_pages` handlers or other apps' triggers.
  - Keep per-app concurrency limits (e.g., max 2 concurrent background runs per app) to protect home hardware.
- **Separate AI I/O timeout from JS CPU budget:**
  - Keep the 10s JS execution guard, while giving each `homestead.ai.*` host call its own bounded I/O timeout (e.g., 45s local / 20s cloud) so valid 15–30s local OCR calls succeed instead of hitting `TIME_LIMIT`.
  - Enforce a per-run AI call cap (default: `3` calls per handler invocation; returns a clear error on the 4th call).
- **QuickJS Host Bridge (`homestead.ai`):**
  - `homestead.ai.available()` → `boolean`
  - `homestead.ai.capabilities()` → `{ available, tiers: { fast, smart, vision }, local_only, remaining_today }`
  - `homestead.ai.generate({ prompt, system?, tier?, schema?, blobs?, max_tokens? })` → `{ text?, data?, tier, provider_kind, usage }`
  - `homestead.ai.classify({ text, labels, context?, tier? })` → `{ label, confidence }` (builds an enum JSON schema internally and delegates to `generate`)
  - `homestead.ai.extract({ prompt?, text?, blobs?, schema, tier? })` → `{ data }`
- **Sandbox integration (`POST /v1/sandboxes`):**
  - Default sandbox runs to `ai_mode: "stub"` (deterministic schema-conforming stub JSON via Task 15's stub generator).
  - Support optional `ai_mode: "live"` with a hard cap of `5` calls per sandbox lifetime, still enforcing app scopes and `local_only`.

### 2. Hub HTTP Endpoints with SSE Streaming (`crates/hub/src/lib.rs`, `crates/hub/src/ai.rs`)
- **`GET /v1/ai/capabilities`:**
  - Accessible to authenticated app sessions (pages / native apps) with `ai:use` and to admins.
  - Returns `{ available, tiers: { fast, smart, vision }, local_only, remaining_today }`.
- **`POST /v1/ai:generate`:**
  - Requires `ai:use` (and `ai:vision` + `blobs:read` if `blobs` is non-empty).
  - Request: `{ prompt, system?, tier?, schema?, blobs?, max_tokens?, stream? }`.
  - Non-streaming (`stream: false`, default): returns JSON `{ text, data, tier, provider_kind, usage }`.
  - Streaming (`stream: true`): returns `Content-Type: text/event-stream` with:
    - `event: delta` / `data: {"text": "..."}`
    - `event: done` / `data: {"text": "...", "data": ..., "tier": "...", "provider_kind": "...", "usage": {...}}`
    - `event: error` / `data: {"code": "...", "message": "..."}`
  - Properly cancels upstream model requests if the client disconnects mid-stream.

### 3. Web SDK & Dynamic TypeScript Definitions (`sdk/js/homestead.js`, `crates/hub/src/sdk.rs`)
- Add `hs.ai` namespace to `sdk/js/homestead.js`:
  - `hs.ai.capabilities()`
  - `hs.ai.available()`
  - `hs.ai.generate(req)`
  - `hs.ai.stream(req, onDelta)` (parses SSE `delta` / `done` / `error` frames and resolves with the final payload)
  - `hs.ai.classify(req)`
  - `hs.ai.extract(req)`
- Update dynamic `/_homestead/homestead.d.ts` generator (`crates/hub/src/sdk.rs`) with full typed definitions for `hs.ai` and `homestead.ai` (handler globals).

### 4. Native Client Library (`clients/homestead-client/src/`)
- Add typed `AiCapabilities`, `AiGenerateRequest`, `AiGenerateResponse`, and `AiStreamChunk` structs to `clients/homestead-client` (exported cleanly via UniFFI for Swift/Kotlin):
  - `Homestead::ai_capabilities(&self) -> Result<AiCapabilities>`
  - `Homestead::ai_generate(&self, req: AiGenerateRequest) -> Result<AiGenerateResponse>`
  - `Homestead::ai_generate_stream(&self, req: AiGenerateRequest, callback: Box<dyn AiStreamCallback>) -> Result<AiGenerateResponse>`

### 5. Example App Integration & Documentation
- Update one starter example (e.g., `examples/grocery-list` or a small companion `examples/receipt-scanner` / optional handler in `examples/grocery-list`) to demonstrate **graceful degradation**:
  - Declares `ai:use` with `ai: { required: false, tiers: ["fast"] }`.
  - When an item is added without an aisle and `homestead.ai.available()` is true, uses `homestead.ai.classify(...)` to suggest the store aisle automatically; when AI is `off`, works normally with zero errors.
- Update `docs/apps.md` to document `ai:use`, `ai:vision`, `homestead.ai.*`, and `POST /v1/ai:generate` (linking to `docs/app-ai-service.md`).

## Acceptance Criteria
- A QuickJS handler can call `homestead.ai.generate` / `classify` / `extract` with structured `schema` and `blobs` references without hitting QuickJS heap limits, and enforces the 3-call per-run cap.
- A simulated slow AI call (e.g., 12s against a mock local server, or 2s with a tightened test JS CPU limit) succeeds inside a QuickJS handler without tripping the JS execution timeout AND without blocking a concurrent handler from completing immediately.
- `POST /v1/ai:generate` with `stream: true` streams SSE `delta` events and a final `done` event from a mock provider, and `hs.ai.stream(...)` consumes them cleanly.
- Sandboxes default to deterministic `sandbox_stub` responses and enforce the 5-call limit when `ai_mode: "live"` is explicitly enabled.
- `clients/homestead-client` tests verify `ai_capabilities`, `ai_generate`, and streaming against a test hub.
- Example app continues passing all tests both with AI `off` and with a mock AI provider configured.

## Tests
- Runtime tests in `crates/hub/src/runtime.rs` (or `crates/hub/tests/api.rs`):
  - Handler `homestead.ai.available()`, `capabilities()`, `classify()`, `extract()`, structured schema validation, and per-run cap rejection on the 4th call.
  - Concurrency test: one handler blocked in a slow mock AI call does not block a second handler from running and finishing first.
  - Separate timeout test: AI I/O duration exceeding JS CPU limit succeeds within the AI I/O timeout.
  - Sandbox stub mode vs. live-capped mode test.
- HTTP & SSE streaming integration tests in `crates/hub/tests/api.rs` for `GET /v1/ai/capabilities` and `POST /v1/ai:generate` (both JSON and `stream: true` SSE).
- Native client tests in `clients/homestead-client`.
- Run `cargo test`, `cargo clippy --all-targets -- -D warnings`, and `node --check sdk/js/homestead.js`.

# Design: Homestead-Brokered App AI Service (`homestead.ai`)

Status: Approved design — ready for implementation (see [Task 15](./tasks/15-homestead-ai-service.md) and [Task 16](./tasks/16-app-ai-sdk-streaming-and-runtime.md)).

## 1. Two Distinct Kinds of AI in Homestead

Homestead deliberately separates **structural AI** from **in-app AI** so families never need a developer API key to run, evolve, or extend their Homestead—while still letting apps do live document OCR, grocery aisle sorting, receipt extraction, and drafting without ever breaking the no-network sandbox.

| Kind | Examples | Mechanism | Credentials Needed |
| --- | --- | --- | --- |
| **Structural / infrequent AI** | Meshing two apps' schemas, resolving a breaking v1 → v2 schema migration, building a new app, writing a reactive Bridge | Deterministic Rust + **MCP Agent Task Queue** (`agent_tasks`, [Task 12](./tasks/12-zero-api-key-agent-onboarding.md)) | **None** — uses the family's existing Claude / ChatGPT / Cursor subscription via OAuth MCP |
| **Live / per-record in-app AI** | Auto-sorting grocery items by aisle, OCR-ing a scanned receipt/bill PDF, extracting due dates, summarizing notes, interactive Q&A | **Homestead-Brokered AI Service** (`/v1/homestead/ai-settings`, `homestead.ai.*`, `POST /v1/ai:generate`) | **Local-first (zero API key)** via auto-detected Ollama / LM Studio (or Apple Foundation Models on macOS); **optional** single cloud API key configured once by the admin |

**Why broker AI through Homestead instead of letting apps call LLM APIs directly?**
1. **Apps stay 100% network-isolated.** Bundled web apps run in a QuickJS sandbox + CSP-locked pages with zero outbound network access. They cannot exfiltrate household data to arbitrary third-party endpoints and never hold API keys.
2. **Configure once, works everywhere.** A family configures their AI model once in Settings (or accepts a local model auto-detected on their computer). Every installed app—and the Steward's own duplicate-merge summaries—shares that single configuration and keeps working if the family switches providers later.
3. **Centralized privacy, budgets, and audit logs.** Admins see every app that uses AI, can pin sensitive apps to local-only models, and get per-app daily budgets so a runaway trigger loop can never burn through a cloud API bill.

---

## 2. Homestead-Wide AI Configuration (`/v1/homestead/ai-settings`)

Promote model configuration out of `steward-settings.model` into a single Homestead-wide configuration resource stored in `Store` (so changes are audited and backed up cleanly, with API secrets kept in the hub's local secret storage / never exported in plain backups).

### Logical Capability Tiers (Not Provider Model Names)
Apps never hardcode `claude-sonnet-4-5` or `llama3.2`. Instead, apps request a **logical capability tier**, and the Homestead maps each tier to the configured local or cloud model:

| Tier | Intended Use | Latency / Cost Profile |
| --- | --- | --- |
| `fast` | Tagging, aisle classification, short extraction, Steward merge copy | Low latency, small local model or fast cloud model |
| `smart` | Multi-document synthesis, complex structured extraction, drafting | Higher reasoning quality |
| `vision` | Reading scanned receipts, bills, PDFs, or photos via `blobs` references | Vision-capable local or cloud model |
| `embed` *(reserved for future use)* | Semantic search / similarity | Vector embeddings |

### Provider Modes (Local-First, Zero-API-Key Default)
1. **`off`** — No live in-app AI configured. Apps degrade gracefully using `homestead.ai.available()` / `capabilities()`. Structural AI via MCP (`agent_tasks`) still works normally.
2. **Local auto-detected (`local`)** — Zero API key, data never leaves the house:
   - Reuses loopback auto-detection from Task 12 (`Ollama` on `127.0.0.1:11434`, `LM Studio` on `127.0.0.1:1234`, plus any user-specified local OpenAI-compatible URL on loopback/LAN).
   - Where available on macOS desktop builds, can also target Apple Foundation Models / local helper bridge via the same adapter interface.
   - Auto-suggests tier assignments (e.g., detected vision-capable model → `vision`, general model → `fast` and `smart`) while letting admins adjust them from a dropdown.
3. **Cloud BYO key (`cloud`)** — Optional collapsed section in Settings (*"Use a cloud AI provider instead"*):
   - Single provider config for **Anthropic**, **OpenAI**, or **Gemini** (or an OpenAI-compatible endpoint).
   - Supports **hybrid routing**: e.g., use local Ollama for `fast` (free, private) and optional cloud for `smart`/`vision`, or keep everything local.

### Steward Reuse
The Steward (`crates/hub/src/steward.rs`) calls the exact same internal `AiService` on the `fast` tier instead of maintaining a separate `steward-settings.model` client. Existing `steward-settings` configs migrate cleanly on startup so nothing breaks for existing setups.

---

## 3. Permissions, Privacy Locks & Guardrails

### Manifest & OAuth Scopes
Apps must explicitly declare AI permissions in `manifest.json` (bundled apps) or `POST /oauth/register` (native apps):
- **`ai:use`** — Text generation, classification, and structured JSON extraction (`fast` / `smart` tiers).
- **`ai:vision`** — Passing `blobs/{id}` images/PDFs to the `vision` tier (also requires `blobs:read`, enforced by the hub).

Apps may optionally declare:
```json
{
  "ai": {
    "required": false,
    "tiers": ["fast", "vision"],
    "default_local_only": true,
    "reason": "Reads scanned receipts and sorts grocery items into store aisles."
  }
}
```
- When `required: false` (recommended), the app works even when AI is `off` and enables smart features automatically when available.
- When `required: true` and AI is `off`, the install preview tells the admin in plain English: *"This app needs an AI model set up on your Homestead to work."*

### Plain-English Privacy Transparency & Per-App `local_only` Lock
Because an app with `receipts:read` + `ai:use` can send receipt fields to whatever provider the Homestead is configured to use:
1. **Install Preview:** Clearly states both the scope (*"Use your Homestead's AI model"*) and where data goes right now (*"Runs privately on this computer via Ollama"* vs. *"Sends prompts to your configured Anthropic account — never to the app developer"*).
2. **Per-App `local_only` Toggle:** Admins can lock any installed app (and apps can suggest `default_local_only: true`) to **Local AI only**.
   - If the Homestead's active provider for the requested tier is a cloud provider, the hub **refuses the call** with a structured `local_only_required` / `unavailable` error—never silently falling back to a cloud API.
   - Example: a family can allow a Recipe Helper to use a cloud model while pinning a Tax & Document Scanner strictly to local models.

### Quotas, Budgets & Audit Logging
To prevent a buggy `on_create` trigger loop during a 500-item bulk import from burning through an API key or pegging the home server's CPU:
- **Per-run call cap:** Max AI calls per single handler invocation (default: `3`).
- **Per-app daily request & token budget:** Configurable per app in Settings (sensible defaults, e.g., `100` calls/day for local, `50` calls/day and a token ceiling for cloud; 429 `quota_exceeded` when reached).
- **Access Log:** Every AI call records an entry in `access_log` with `actor` (app/handler/member), `tier`, `provider_kind` (`local` | `cloud` | `sandbox_stub`), `blob_count`, `input_tokens`, `output_tokens`, `latency_ms`, and `outcome` (never logging raw secret prompts in aggregate summaries).

---

## 4. App Calling Surfaces

### A. QuickJS Handlers (`homestead.ai.*`)
Available inside app handlers (`triggers`, `schedules`, `from_pages`) when the app has `ai:use` (and `ai:vision` + `blobs:read` when passing `blobs`):

- `homestead.ai.available()` → `boolean` (whether at least one usable tier is available for this app under its `local_only` setting).
- `homestead.ai.capabilities()` → `{ available: boolean, tiers: { fast: boolean, smart: boolean, vision: boolean }, local_only: boolean, remaining_today: number }`.
- `homestead.ai.generate(req)` → `{ text?: string, data?: object, tier: string, provider_kind: "local" | "cloud" | "sandbox_stub", usage: { input_tokens, output_tokens } }`:
  ```js
  const result = homestead.ai.generate({
    tier: "vision", // "fast" | "smart" | "vision" (default: "fast")
    system: "Extract merchant, total, and line items from this receipt.",
    prompt: "Parse the attached receipt image.",
    blobs: ["blobs/bl_9f2a1c"], // hub reads blob bytes directly!
    schema: {
      type: "object",
      required: ["merchant", "total"],
      properties: {
        merchant: { type: "string" },
        total: { type: "number" },
        items: { type: "array", items: { type: "string" } }
      }
    },
    max_tokens: 800
  });
  // result.data is validated against `schema` by the hub before returning!
  ```
- Convenience helpers (built on `generate` with strict structured schemas):
  - `homestead.ai.classify({ text, labels, context?, tier? })` → `{ label, confidence }`
  - `homestead.ai.extract({ prompt?, text?, blobs?, schema, tier? })` → `{ data }`

**Key architectural rules for handlers:**
1. **Structured JSON `schema` from day one.** Apps almost always want typed data (`{ aisle: "Produce" }`, `{ merchant, total, due_date }`), not prose. The hub enforces provider structured output / JSON mode and validates the returned JSON against the requested schema (with a single repair retry if needed) before returning `result.data`.
2. **Pass `blobs` by reference, never base64.** Passing `blobs: ["blobs/bl_..."]` lets the hub verify `blobs:read` + `ai:vision`, check MIME type/size limits, and stream/read the bytes directly into the model request—avoiding pushing 10 MB base64 strings through QuickJS's 64 MB heap.

### B. Runtime Concurrency & Timeout Architecture (`crates/hub/src/runtime.rs`)
Today, QuickJS handlers run synchronously on a single worker queue with a strict 10-second wall-clock `TIME_LIMIT`. A local vision OCR call on a home computer can easily take 15–30 seconds—which would time out every vision handler AND freeze every other trigger on the Homestead while waiting.

To fix this cleanly:
- **Separate CPU budget from AI I/O budget:** QuickJS script execution keeps its tight CPU / wall-clock guard (10s for JS execution), while each `homestead.ai.*` host call has its own bounded I/O timeout (e.g., 45s for local `vision`/`smart`, 20s for `fast`/cloud) that does not count against JS CPU time.
- **Concurrent worker pool:** Replace the single serialized handler worker with a bounded worker pool (e.g., 4 workers, configurable) with per-app / per-trigger concurrency caps so a slow background OCR trigger never blocks interactive `from_pages` handlers or other apps' triggers.
- **Per-run call guard:** Enforce the max AI calls per handler invocation inside the host bridge.

### C. App Pages & Native Apps (HTTP + Streaming)
Background handlers are ideal for reactive triggers (auto-categorize on create, OCR on upload), while interactive UIs (drafting, recipe Q&A, smart search) need streaming responses without bouncing through a `from_pages` handler.

- **`GET /v1/ai/capabilities`** (accessible to apps/pages/native clients with `ai:use`, and to admins): returns `{ available, tiers, local_only, remaining_today }`.
- **`POST /v1/ai:generate`** (AEP custom method, requires `ai:use`, plus `ai:vision` + `blobs:read` if `blobs` is non-empty):
  - Request body matches `homestead.ai.generate(...)`, plus optional `"stream": true`.
  - When `"stream": false` (default): returns JSON `{ text, data, tier, provider_kind, usage }`.
  - When `"stream": true`: returns `text/event-stream` (SSE) with `delta` events (`{ "text": "..." }`), final `done` event (`{ "text", "data", "tier", "provider_kind", "usage" }`), or `error` event.
- **Web SDK (`sdk/js/homestead.js` + dynamic `homestead.d.ts`):**
  - `hs.ai.capabilities()`
  - `hs.ai.generate(req)` (returns Promise)
  - `hs.ai.stream(req, onDelta)` (async iterator / callback over SSE)
  - `hs.ai.classify(req)` / `hs.ai.extract(req)`
- **Native Client (`clients/homestead-client`):**
  - `Homestead::ai_capabilities()`
  - `Homestead::ai_generate(req)`
  - `Homestead::ai_extract(req)` (plus streaming callback/stream support for UniFFI bindings)

---

## 5. Sandboxes & Testing
When a builder agent or developer tests an app in a sandbox (`POST /v1/sandboxes`):
- **Default (`stub` mode):** `homestead.ai.*` and `POST /v1/ai:generate` return **deterministic, schema-conforming stub JSON** generated directly from the request's `schema` (or a predictable stub string if no schema is given), with `provider_kind: "sandbox_stub"`. This keeps agent test loops instant, offline, and free of API charges.
- **Optional real-model testing:** An admin or test caller can explicitly opt a sandbox into `"ai_mode": "live"` with a tight cap (e.g., max 5 calls per sandbox lifetime), still obeying `local_only` and `ai:use`/`ai:vision` scopes.

---

## 6. Non-Goals (Out of Scope for Initial Rollout)
- **No app-supplied API keys or custom external LLM URLs.** Apps never choose arbitrary network endpoints.
- **No agentic tool-calling loops inside `homestead.ai.generate`.** Multi-step reasoning and schema/app building belong in the MCP Agent Task Queue ([Task 12](./tasks/12-zero-api-key-agent-onboarding.md)), not autonomous unbounded loops inside app handlers.
- **No bundled multi-GB model downloads inside the Homestead installer.** Homestead detects and connects to local runtimes (Ollama / LM Studio / OS-native models) rather than bloating the desktop app installer.

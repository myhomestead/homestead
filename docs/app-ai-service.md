# Homestead-Brokered App AI Service (`homestead.ai`)

Status: Implemented.

## 1. Two Distinct Kinds of AI in Homestead

Homestead separates **assistant/builder AI** from **in-app AI** so families
never need a developer API key to build or interact with their Homestead —
while still letting apps classify documents, sort grocery aisles, extract
receipts, and summarize notes without ever breaking the zero-network sandbox.

| Kind | Examples | Mechanism | Credentials Needed |
| --- | --- | --- | --- |
| **Assistant & App Builder AI** | Answering questions about household data, building or remixing an app in a sandbox, inspecting schemas | **OAuth 2.1 MCP Server** (`/mcp`, see [AI Agents & MCP](./agents.md)) | **None** — uses your existing Claude / ChatGPT / Gemini / Cursor subscription |
| **Live / per-record in-app AI** | Auto-classifying uploaded documents, sorting grocery items by aisle, OCR-ing a scanned receipt/bill PDF, drafting | **Homestead-Brokered AI Service** (`/v1/homestead/ai-settings`, `homestead.ai.*`, `POST /v1/ai:generate`) | **Local-first (zero API key)** via auto-detected Ollama / LM Studio; **optional** single cloud API key configured once by the admin |

**Why broker AI through Homestead instead of letting apps call LLM APIs directly?**
1. **Apps stay 100% network-isolated.** Bundled web apps run in a QuickJS sandbox + CSP-locked pages with zero outbound network access. They cannot exfiltrate household data to arbitrary third-party endpoints and never hold API keys.
2. **Configure once, works everywhere.** A family configures their AI model once in **AI & MCP** (or accepts a local model auto-detected on their computer). Every installed app shares that single configuration and keeps working if the family switches providers later.
3. **Centralized privacy, budgets, and audit logs.** Admins see every app that uses AI, can pin sensitive apps to local-only models, and get per-app daily budgets so a runaway trigger loop can never burn through a cloud API bill.

---

## 2. Homestead-Wide AI Configuration (`/v1/homestead/ai-settings`)

AI configuration is stored as a Homestead-wide resource in `Store` (so settings
are audited and backed up cleanly, while API secrets stay in local secret
storage and are never exported in plaintext).

### Logical Capability Tiers (Not Provider Model Names)
Apps never hardcode `claude-sonnet-4-5` or `llama3.2`. Instead, apps request a
**logical capability tier**, and the Homestead maps each tier to the configured
local or cloud model:

| Tier | Intended Use | Latency / Cost Profile |
| --- | --- | --- |
| `fast` | Tagging, document/aisle classification, short extraction | Low latency, small local model or fast cloud model |
| `smart` | Multi-document synthesis, complex structured extraction, drafting | Higher reasoning quality |
| `vision` | Reading scanned receipts, bills, PDFs, or photos via `blobs` references | Vision-capable local or cloud model |

### Provider Modes (Local-First, Zero-API-Key Default)
1. **`off`** — No live in-app AI configured. Apps degrade gracefully using `homestead.ai.available()` / `capabilities()`. MCP assistants still work normally.
2. **Local auto-detected (`local`)** — Zero API key, data never leaves the house:
   - Auto-detects **Ollama** (`127.0.0.1:11434`), **LM Studio** (`127.0.0.1:1234`), or any configured local OpenAI-compatible URL.
   - Auto-suggests tier assignments while letting admins adjust them from a dropdown.
3. **Cloud BYO key (`cloud`)** — Optional provider configuration for **Anthropic**, **OpenAI**, or **Gemini** (or an OpenAI-compatible endpoint). Supports **hybrid routing**: for example, local Ollama for `fast` and optional cloud for `smart` or `vision`.

---

## 3. Permissions, Privacy Locks & Guardrails

### Manifest Scopes
Apps must explicitly declare AI permissions in `manifest.json`:
- **`ai:use`** — Text generation, classification, and structured JSON extraction (`fast` / `smart` tiers).
- **`ai:vision`** — Passing `blobs/{id}` images/PDFs to the `vision` tier (also requires `ai:use` and `blobs:read`, enforced by the hub).

Apps may optionally declare:
```json
{
  "ai": {
    "required": false,
    "tiers": ["fast", "vision"],
    "default_local_only": true,
    "reason": "Classifies uploaded documents and extracts receipt details."
  }
}
```
- When `required: false` (recommended), the app works even when AI is `off` and enables smart features automatically when available.
- When `required: true` and AI is `off`, the install preview tells the admin in plain English that the app needs an AI model configured.

### Plain-English Privacy Transparency & Per-App `local_only` Lock
1. **Install Preview:** Clearly states both the scope (*"Use your Homestead's AI model"*) and where prompts go right now (*"Runs privately on this computer via Ollama"* vs. *"Sends prompts to your configured cloud account — never to the app developer"*).
2. **Per-App `local_only` Toggle (`GET/PATCH /v1/apps/{id}/ai-policy`):** Admins can lock any installed app (and apps can suggest `default_local_only: true`) to **Local AI only**.
   - If the active provider for the requested tier is a cloud provider, the hub **refuses the call** with a structured error — never silently falling back to a cloud API.

### Quotas, Budgets & Audit Logging
- **Per-run call cap:** Max AI calls per single handler invocation (default: `3`).
- **Per-app daily request & token budget:** Configurable per app (`429 quota_exceeded` when reached).
- **Access Log:** Every AI call records an entry in `access_log` with actor, tier, provider kind (`local` | `cloud` | `sandbox_stub`), blob count, token usage, latency, and outcome.

---

## 4. App Calling Surfaces

### A. QuickJS Handlers (`homestead.ai.*`)
Available inside app handlers (`triggers`, `schedules`, `from_pages`) when the
app has `ai:use` (and `ai:vision` + `blobs:read` when passing `blobs`):

- `homestead.ai.available()` → `boolean`
- `homestead.ai.capabilities()` → `{ available, tiers: { fast, smart, vision }, local_only, remaining_today }`
- `homestead.ai.generate(req)` → `{ text?, data?, tier, provider_kind, usage }`
  ```js
  const result = homestead.ai.generate({
    tier: "vision", // "fast" | "smart" | "vision" (default: "fast")
    system: "Extract merchant, total, and line items from this receipt.",
    prompt: "Parse the attached receipt image.",
    blobs: ["blobs/bl_9f2a1c"], // hub reads blob bytes directly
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
  ```
- Convenience helpers built on `generate`:
  - `homestead.ai.classify({ text, labels, context?, tier? })` → `{ label, confidence }`
  - `homestead.ai.extract({ prompt?, text?, blobs?, schema, tier? })` → `{ data }`

**Key rules:**
1. **Use structured JSON `schema`:** The hub enforces structured output and validates the returned JSON before returning `result.data`.
2. **Pass `blobs` by reference, never base64:** Passing `blobs: ["blobs/bl_..."]` lets the hub verify `blobs:read` + `ai:vision`, enforce MIME/size limits, and stream bytes directly without bloating QuickJS's 64 MB heap.

### B. Runtime Concurrency & Timeouts (`crates/hub/src/runtime.rs`)
- **Separate CPU budget from AI I/O budget:** QuickJS keeps its strict 10-second JS execution guard, while each `homestead.ai.*` call has its own bounded I/O timeout (45s for local `vision`/`smart`, 20s for `fast`/cloud) excluded from JS CPU time.
- **Concurrent worker pool:** Background triggers run on a bounded worker pool (4 workers, max 2 concurrent background runs per app), while interactive `from_pages` handlers run directly without queueing behind background triggers.

### C. App Pages (HTTP + Streaming via Web SDK)
- **`GET /v1/ai/capabilities`** — returns `{ available, tiers, local_only, remaining_today }`.
- **`POST /v1/ai:generate`** — request body matches `homestead.ai.generate(...)`, plus optional `"stream": true` for Server-Sent Events (`delta`, `done`, `error`).
- **Client SDK (`@myhomestead/sdk`):**
  - `hs.ai.available()` / `hs.ai.capabilities()`
  - `hs.ai.generate(req)`
  - `hs.ai.stream(req, onDelta?, opts?)`
  - `hs.ai.classify(req)` / `hs.ai.extract(req)`

---

## 5. Sandboxes & Testing
When testing an app in a sandbox (`POST /v1/sandboxes`):
- **Default (`ai_mode: "stub"`):** `homestead.ai.*` and `POST /v1/ai:generate` return deterministic, schema-conforming stub JSON (`provider_kind: "sandbox_stub"`) so sandbox test loops are instant, offline, and free.
- **Optional live mode (`ai_mode: "live"`):** Delegates to the Homestead's configured AI provider with a hard 5-call lifetime cap per sandbox while isolating blobs and policies strictly to the sandbox store.

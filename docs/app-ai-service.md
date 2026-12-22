# Homestead-Brokered AI Service (`hs.ai`)

Status: Implemented.

## 1. Two Distinct Kinds of AI in Homestead

Homestead separates **external AI agents** from **brokered in-app AI** so both interactive assistants and backend application logic work cleanly without scattering API keys across frontends and workers:

| Kind | Examples | Mechanism | Credentials Needed |
| --- | --- | --- | --- |
| **External AI Agents & Assistants** | Querying collections, drafting updates, running Custom Actions, proposing changes for human review | **OAuth 2.1 MCP Server** (`/mcp`, see [AI Agents & MCP](./agents.md)) | **None** — uses your existing Claude / ChatGPT / Gemini / Cursor client |
| **In-App & Worker AI (`hs.ai`)** | Auto-classifying uploaded documents, extracting receipt line items from PDFs/images, summarizing records | **Homestead-Brokered AI Service** (`/v1/homestead/ai-settings`, `POST /v1/ai:generate`, `@myhomestead/sdk` `hs.ai.*`) | **Local-first (zero API key)** via auto-detected Ollama / LM Studio; **optional** single cloud API key configured once by an operator |

**Why broker AI through Homestead instead of letting every app and worker call LLM APIs directly?**
1. **No scattered API keys.** Web apps and Pull Workers authenticate to Homestead with scoped tokens and never hold raw OpenAI, Anthropic, or Gemini keys.
2. **Configure once, swap providers anywhere.** Configure local Ollama/LM Studio or a cloud provider once in **AI & MCP**. Every app and Pull Worker requests a logical capability tier (`fast`, `smart`, `vision`) and keeps working when you change models.
3. **Centralized privacy, budgets, and audit logs.** Operators see every app calling AI, can lock sensitive apps to local-only models (`local_only`), and enforce per-app daily request and token budgets.

---

## 2. Homestead-Wide AI Configuration (`/v1/homestead/ai-settings`)

AI configuration is stored in `Store` (so settings are audited and backed up cleanly, while provider API keys remain in local secret storage and are never exported in plaintext).

### Logical Capability Tiers (Not Provider Model Names)

Apps and workers never hardcode provider model IDs. Instead, they request a **logical capability tier**, and Homestead routes each tier to the configured local or cloud model:

| Tier | Intended Use | Latency / Cost Profile |
| --- | --- | --- |
| `fast` | Tagging, classification, short structured extraction | Low latency, small local model or fast cloud model |
| `smart` | Multi-document synthesis, complex structured extraction, drafting | Higher reasoning quality |
| `vision` | Reading scanned receipts, invoices, PDFs, or images via `blobs` references | Vision-capable local or cloud model |

### Provider Modes (Local-First Default)

1. **`off`** — No brokered AI configured. Apps degrade gracefully using `hs.ai.available()` / `hs.ai.capabilities()`. MCP agents continue working normally.
2. **Local auto-detected (`local`)** — Zero API key, prompts stay on your machine:
   - Auto-detects **Ollama** (`127.0.0.1:11434`), **LM Studio** (`127.0.0.1:1234`), or any local OpenAI-compatible URL.
   - Suggests tier assignments while letting operators override them in the Console.
3. **Cloud BYO key (`cloud`)** — Optional provider configuration for **Anthropic**, **OpenAI**, or **Gemini** (or any OpenAI-compatible endpoint). Supports **hybrid routing** (for example, local Ollama for `fast` and cloud for `smart` or `vision`).

---

## 3. Permissions, Privacy Locks & Guardrails

### Scopes

Apps and tokens must explicitly hold AI scopes:
- **`ai:use`** — Text generation, classification, and structured JSON extraction (`fast` / `smart` tiers).
- **`ai:vision`** — Passing `blobs/{id}` images/PDFs to the `vision` tier (also requires `ai:use` and `blobs:read`, enforced by Homestead).

### Per-App `local_only` Privacy Lock

- **`GET/PATCH /v1/apps/{id}/ai-policy`:** Operators can lock any app or worker to **Local AI only**.
- If the active provider for the requested tier is a cloud provider, Homestead **refuses the call** with a structured error rather than silently falling back to a cloud API.

### Quotas, Budgets & Audit Logging

- **Per-app daily request & token budget:** Configurable per app (`429 quota_exceeded` when reached).
- **Access Log:** Every AI call records actor, tier, provider kind (`local` | `cloud`), blob count, token usage, latency, and outcome.

---

## 4. Calling Surfaces (HTTP & `@myhomestead/sdk`)

### HTTP Endpoints

- **`GET /v1/ai/capabilities`** — returns `{ available, tiers: { fast, smart, vision }, local_only, remaining_today }`.
- **`POST /v1/ai:generate`** — generates text or schema-validated structured JSON (`{ text?, data?, tier, provider_kind, usage }`), with optional `"stream": true` for Server-Sent Events (`delta`, `done`, `error`).

### JavaScript / TypeScript SDK (`@myhomestead/sdk`)

Available in browser apps, Node.js services, and Pull Workers (`hs.ai.*`):

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

if (await hs.ai.available()) {
  // Structured extraction with blob references (never base64)
  const { data } = await hs.ai.extract({
    tier: "vision",
    blobs: ["blobs/bl_9f2a1c"],
    prompt: "Extract merchant, total, and line items from this receipt.",
    schema: {
      type: "object",
      required: ["merchant", "total"],
      properties: {
        merchant: { type: "string" },
        total: { type: "number" },
        items: { type: "array", items: { type: "string" } },
      },
    },
    max_tokens: 800,
  });

  // Streaming text generation
  await hs.ai.stream(
    { tier: "smart", prompt: "Summarize this quarter's expenses." },
    (delta) => process.stdout.write(delta),
  );
}
```

Available SDK methods:
- `hs.ai.available()` → `Promise<boolean>`
- `hs.ai.capabilities()` → `Promise<{ available, tiers, local_only, remaining_today }>`
- `hs.ai.generate(req)` → `Promise<{ text?, data?, tier, provider_kind, usage }>`
- `hs.ai.stream(req, onDelta?, opts?)`
- `hs.ai.classify({ text, labels, context?, tier? })` → `Promise<{ label, confidence }>`
- `hs.ai.extract({ prompt?, text?, blobs?, schema, tier? })` → `Promise<{ data }>`

**Best practices:**
1. **Use structured JSON `schema`:** Homestead enforces structured output and validates the returned JSON before populating `data`.
2. **Pass `blobs` by reference, never base64:** Passing `blobs: ["blobs/bl_..."]` lets Homestead verify `blobs:read` + `ai:vision`, enforce MIME/size limits, and stream bytes directly to the model provider.

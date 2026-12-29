# Brokered AI Service & OpenAI Proxy

Homestead separates **external AI agents** (connecting into your data over `/mcp`) from **brokered AI** (your apps, Pull Workers, zero-worker AI hooks, and cron schedules calling an LLM through Homestead).

Brokering AI through Homestead gives you three practical benefits:

1. **Zero scattered API keys:** Web apps, Pull Workers, and third-party SDKs authenticate with scoped Homestead tokens and never hold raw OpenAI, Anthropic, or Gemini keys.
2. **Local-first by default, swap models in one place:** Configure **Ollama**, **LM Studio**, or a cloud provider once under **Integrations** (`#/integrations`) in the Console. Callers ask for a logical tier (`fast`, `smart`, `vision`)—swap models later without changing app code.
3. **Privacy locks, budgets & audit logs:** Lock sensitive apps to local-only models (`local_only`), enforce per-app daily request and token budgets, and audit every call.

---

## 1. Configuring Providers & Capability Tiers

Open **Integrations** (`#/integrations`) in the Console (or call `GET/PATCH /v1/homestead/ai-settings`) to configure your providers. API keys are stored in local secret storage and never exported in plaintext.

### Provider Modes

- **`off`** — Brokered AI disabled. Apps check `hs.ai.available()` and degrade gracefully; MCP agents continue working normally.
- **Local (`local`)** — Zero API key; prompts stay on your machine. Auto-detects **Ollama** (`127.0.0.1:11434`), **LM Studio** (`127.0.0.1:1234`), or any local OpenAI-compatible server.
- **Cloud (`cloud`) & Hybrid** — Bring your own **Anthropic**, **OpenAI**, **Gemini**, or OpenAI-compatible API key. You can route tiers independently (for example, local Ollama for `fast` tagging and cloud for `smart` synthesis or `vision` PDF extraction).

### Logical Capability Tiers

| Tier | Intended Use |
| --- | --- |
| `fast` | Classification, tagging, short structured extraction, low-latency `before_*` AI hooks |
| `smart` | Multi-record synthesis, summaries, drafting proposals, scheduled digests |
| `vision` | Reading scanned receipts, invoices, images, or PDFs via `blobs/{id}` references |

---

## 2. Using Brokered AI from `@myhomestead/sdk`

Apps, Node.js scripts, and Pull Workers call `hs.ai.*` (backed by `GET /v1/ai/capabilities` and `POST /v1/ai:generate`):

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

if (await hs.ai.available()) {
  // Structured JSON extraction with blob references (never base64)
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

  // Streaming text generation over SSE
  await hs.ai.stream(
    { tier: "smart", prompt: "Summarize this quarter's expenses." },
    (delta) => process.stdout.write(delta),
  );
}
```

**Available SDK methods:**
- `hs.ai.available()` → `Promise<boolean>`
- `hs.ai.capabilities()` → `Promise<{ available, tiers, local_only, remaining_today }>`
- `hs.ai.generate(req)` → `Promise<{ text?, data?, tier, provider_kind, usage }>`
- `hs.ai.stream(req, onDelta?, opts?)`
- `hs.ai.classify({ text, labels, context?, tier? })` → `Promise<{ label, confidence }>`
- `hs.ai.extract({ prompt?, text?, blobs?, schema, tier? })` → `Promise<{ data }>`

---

## 3. OpenAI-Compatible Proxy (`/v1/ai/openai/v1/*`)

Already using the official OpenAI SDK, Vercel AI SDK, LangChain, LiteLLM, or a Python/Go client? Point its `baseURL` at Homestead's built-in OpenAI-compatible proxy and pass a scoped Homestead token (`ai:use`) as the API key:

- **`GET /v1/ai/openai/v1/models`** — lists available Homestead tiers (`fast`, `smart`, `vision`) as OpenAI model IDs.
- **`POST /v1/ai/openai/v1/chat/completions`** — supports standard messages, streaming (`"stream": true`), structured JSON output, and tool calls—while still enforcing Homestead's `local_only` privacy lock, daily quotas, and audit logs.

```ts
import OpenAI from "openai";

const openai = new OpenAI({
  baseURL: "http://localhost:8787/v1/ai/openai/v1",
  apiKey: process.env.HOMESTEAD_TOKEN, // scoped with `ai:use`
});

const completion = await openai.chat.completions.create({
  model: "smart", // Homestead tier: "fast" | "smart" | "vision"
  messages: [{ role: "user", content: "Summarize today's open tasks." }],
});
```

---

## 4. Built-In AI for Hooks, Actions, Schedules & MCP

Homestead's brokered AI service also powers:
- **Zero-worker AI hooks & actions** (`--ai-prompt` / `ai:` in `homestead.yaml`) — see [Hooks, Custom Actions & Schedules](hooks-and-actions.md).
- **Proactive cron schedules** — draft reports or propose record updates on a schedule without running an external worker.
- **MCP `ai_generate` tool** — available to authorized MCP clients holding `ai:use`.

---

## 5. Permissions, Privacy Locks & Budgets

- **Required scopes:**
  - `ai:use` — text generation, classification, structured JSON extraction, and OpenAI proxy access.
  - `ai:vision` — passing `blobs/{id}` images/PDFs to `vision` (also enforces `ai:use` and `blobs:read` on every referenced blob).
- **Per-app `local_only` privacy lock (`GET/PATCH /v1/apps/{id}/ai-policy`):** Lock any app or worker to local models only. If the requested tier points at a cloud provider, Homestead refuses the call instead of silently leaking data to the cloud.
- **Quotas & auditing:** Set per-app daily request and token budgets (`429 quota_exceeded` when reached). Every call logs actor, tier, provider kind (`local` | `cloud`), token usage, latency, and outcome.

**Best practices:**
1. Always pass a JSON `schema` when you need machine-readable fields—Homestead enforces structured output and validates the JSON before returning `data`.
2. Pass files via `blobs: ["blobs/bl_..."]` rather than inline base64 so Homestead verifies `blobs:read` + `ai:vision` and streams bytes directly to the provider.

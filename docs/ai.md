# Brokered AI & OpenAI Proxy

Homestead distinguishes **external AI agents** (connecting into your data over `/mcp`) from **brokered AI** (your apps, Pull Workers, zero-worker AI hooks, and cron schedules calling an LLM *through* Homestead).

Brokering AI through Homestead solves three headaches at once:

1. **Zero scattered API keys:** Frontends, Pull Workers, and third-party SDKs authenticate with scoped Homestead tokens (`ai:use`) and never touch raw OpenAI, Anthropic, or Gemini keys.
2. **Local-first by default, swap models in one place:** Configure **Ollama**, **LM Studio**, or a cloud provider once in **Integrations** (`#/integrations`). Callers request logical tiers (`fast`, `smart`, `vision`)—upgrade or swap models later without changing app code.
3. **Privacy locks, quotas & audit trails:** Lock sensitive apps to local-only models (`local_only`), enforce daily request and token budgets, and log every call.

---

## 1. Configuring Providers & Logical Tiers

Open **Integrations** (`#/integrations`) in the Admin Console (or call `GET/PATCH /v1/homestead/ai-settings`). Provider API keys are stored in local secret storage and never exported in plaintext.

### Provider Modes

- **`off`** — Brokered AI disabled. Apps check `await hs.ai.available()` and degrade cleanly; MCP agents continue working normally.
- **Local (`local`)** — Zero API key; prompts stay on your machine. Auto-detects **Ollama** (`127.0.0.1:11434`), **LM Studio** (`127.0.0.1:1234`), or any local OpenAI-compatible server.
- **Cloud (`cloud`) & Hybrid** — Bring your own **OpenAI**, **Anthropic**, **Gemini**, or OpenAI-compatible endpoint. Route tiers independently (for example, local Ollama for `fast` classification and cloud for `smart` synthesis or `vision` receipt OCR).

### Logical Capability Tiers

| Tier | Intended Workload |
| --- | --- |
| `fast` | Tagging, classification, short JSON extraction, low-latency `before_*` AI hooks. |
| `smart` | Multi-record synthesis, summaries, drafting proposals, scheduled digests. |
| `vision` | Reading scanned receipts, invoices, images, or PDFs via `blobs/{id}` references. |

---

## 2. Calling Brokered AI (`@myhomestead/sdk` & OpenAI Proxy)

<!-- tabs:start -->
#### `@myhomestead/sdk` (`hs.ai.*`)
```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN, // requires `ai:use` (+ `ai:vision`, `blobs:read` for blobs)
});

if (await hs.ai.available()) {
  // Structured JSON extraction with blob reference (never inline base64)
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

  // Streaming generation over SSE
  await hs.ai.stream(
    { tier: "smart", prompt: "Summarize this quarter's expenses." },
    (delta) => process.stdout.write(delta),
  );
}
```

#### OpenAI SDK (`/v1/ai/openai/v1`)
Point the official OpenAI SDK, Vercel AI SDK, LangChain, LiteLLM, or any OpenAI-compatible client at Homestead's built-in proxy using a scoped Homestead token (`ai:use`) as the API key:

```ts
import OpenAI from "openai";

const openai = new OpenAI({
  baseURL: "http://localhost:8787/v1/ai/openai/v1",
  apiKey: process.env.HOMESTEAD_TOKEN,
});

const completion = await openai.chat.completions.create({
  model: "smart", // Homestead tier: "fast" | "smart" | "vision"
  messages: [{ role: "user", content: "Summarize today's open tasks." }],
});
```

Supported OpenAI proxy endpoints:
- `GET /v1/ai/openai/v1/models` — lists available tiers (`fast`, `smart`, `vision`).
- `POST /v1/ai/openai/v1/chat/completions` — supports messages, streaming (`"stream": true`), structured JSON output, and tool calls—while enforcing Homestead's `local_only` lock, daily quotas, and audit logs.
<!-- tabs:end -->

### SDK Helper Methods

| Method | Returns |
| --- | --- |
| `hs.ai.available()` | `Promise<boolean>` |
| `hs.ai.capabilities()` | `Promise<{ available, tiers, local_only, remaining_today }>` |
| `hs.ai.generate(req)` | `Promise<{ text?, data?, tier, provider_kind, usage }>` |
| `hs.ai.stream(req, onDelta?, opts?)` | Streams SSE text deltas |
| `hs.ai.classify({ text, labels, context?, tier? })` | `Promise<{ label, confidence }>` |
| `hs.ai.extract({ prompt?, text?, blobs?, schema, tier? })` | `Promise<{ data }>` (JSON-Schema validated) |

---

## 3. Zero-Worker AI in Hooks, Actions, Schedules & MCP

Brokered AI also powers built-in automation with zero external code:
- **Zero-worker AI hooks & actions:** Use `ai:` in `homestead.yaml` or `--ai-prompt` in the CLI to classify, mutate, or propose records automatically. See [Hooks, Actions & Schedules](automation.md).
- **Proactive cron schedules:** Draft weekly digests or triage queues on a schedule using `ai.mode: propose`.
- **MCP `ai_generate` tool:** Available to authorized MCP clients holding `ai:use`.

---

## 4. Permissions, `local_only` Privacy Locks & Daily Quotas

- **Required scopes:**
  - `ai:use` — text generation, classification, structured extraction, and OpenAI proxy access.
  - `ai:vision` — passing `blobs/{id}` images/PDFs to `vision` (also checks `ai:use` and `blobs:read` on every referenced blob).
- **Per-app `local_only` privacy lock (`GET/PATCH /v1/apps/{id}/ai-policy` or `ai_policy:` in `homestead.yaml`):** Lock sensitive apps or agents to local models only. If the requested tier routes to a cloud provider, Homestead refuses the request instead of silently sending private data off-machine.
- **Daily budgets & auditing:** Cap `daily_call_limit` and `daily_token_limit` per app (`429 quota_exceeded` when reached). Every call logs actor, tier, provider kind (`local` | `cloud`), token usage, latency, and outcome.

```yaml
agents:
  receipt-scanner:
    display_name: Receipt Scanner
    scopes: [expenses:write, blobs:read, ai:use, ai:vision]
    ai_policy:
      local_only: true
      daily_call_limit: 200
      daily_token_limit: 250000
```

> [!TIP]
> Always pass a JSON `schema` when extracting structured fields, and reference uploaded files via `blobs: ["blobs/bl_..."]` instead of inline base64 so Homestead verifies `blobs:read` + `ai:vision` and streams bytes cleanly.

---

## Next Steps

<!-- cards:start -->
- [Hooks, Actions & Schedules](automation.md) — Use brokered AI directly inside `before_*` hooks, Custom Actions, and cron schedules.
- [Recipes & Cookbook](recipes.md) — Copy-paste the Receipt OCR & Nightly AI Digest blueprints.
- [Troubleshooting & FAQ](troubleshooting.md) — Fix Ollama/LM Studio connectivity or `local_only` blocks.
<!-- cards:end -->

# Brokered AI and OpenAI proxy

Homestead separates external AI agents (which connect to your data over `/mcp`) from brokered AI (your apps, Pull Workers, zero-worker AI hooks, and cron schedules calling an LLM through Homestead).

Brokering AI through Homestead gives you three safeguards:

1. **No scattered API keys.** Frontends, Pull Workers, and third-party SDKs authenticate with scoped Homestead tokens (`ai:use`). They never hold raw OpenAI, Anthropic, or Gemini keys.
2. **One place to configure models.** Set up Ollama, LM Studio, or a cloud provider once in **Integrations** (`#/integrations`). Callers request logical tiers (`fast`, `smart`, `vision`), so you can swap models later without changing app code.
3. **Privacy locks, quotas, and audit trails.** Restrict sensitive apps to local models (`local_only`), cap daily requests and tokens, and log every call.

---

## Configure providers and logical tiers

Open **Integrations** (`#/integrations`) in the Admin Console, or call `GET /v1/homestead/ai-settings` and `PATCH /v1/homestead/ai-settings`. Homestead stores provider API keys in local secret storage and never exports them in plaintext.

### Provider modes

- **`off`.** Brokered AI is disabled. Apps check `await hs.ai.available()` and degrade cleanly. External MCP agents continue working.
- **Local (`local`).** No API key is needed, and prompts stay on your machine. Homestead auto-detects Ollama (`127.0.0.1:11434`), LM Studio (`127.0.0.1:1234`), or any local OpenAI-compatible server.
- **Cloud (`cloud`) and hybrid.** Connect OpenAI, Anthropic, Gemini, or an OpenAI-compatible endpoint. You can route each tier independently, such as local Ollama for `fast` classification and a cloud model for `smart` synthesis or `vision` receipt OCR.

### Logical capability tiers

| Tier | Intended workload |
| --- | --- |
| `fast` | Tagging, classification, short JSON extraction, and low-latency `before_*` AI hooks. |
| `smart` | Multi-record synthesis, summaries, drafted proposals, and scheduled digests. |
| `vision` | Reading scanned receipts, invoices, images, or PDFs via `blobs/{id}` references. |

---

## Call brokered AI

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
Point the official OpenAI SDK, Vercel AI SDK, LangChain, LiteLLM, or any OpenAI-compatible client at Homestead's built-in proxy. Pass a scoped Homestead token (`ai:use`) as the API key:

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

- `GET /v1/ai/openai/v1/models` lists available tiers (`fast`, `smart`, `vision`).
- `POST /v1/ai/openai/v1/chat/completions` supports messages, streaming (`"stream": true`), structured JSON output, and tool calls while enforcing Homestead's `local_only` lock, daily quotas, and audit logs.
<!-- tabs:end -->

### SDK helper methods

| Method | Returns |
| --- | --- |
| `hs.ai.available()` | `Promise<boolean>` |
| `hs.ai.capabilities()` | `Promise<{ available, tiers, local_only, remaining_today }>` |
| `hs.ai.generate(req)` | `Promise<{ text?, data?, tier, provider_kind, usage }>` |
| `hs.ai.stream(req, onDelta?, opts?)` | Streams SSE text deltas |
| `hs.ai.classify({ text, labels, context?, tier? })` | `Promise<{ label, confidence }>` |
| `hs.ai.extract({ prompt?, text?, blobs?, schema, tier? })` | `Promise<{ data }>` (validated against JSON Schema) |

---

## Zero-worker AI in hooks, actions, schedules, and MCP

Brokered AI also powers built-in automation without running external worker code:

- **Zero-worker AI hooks and actions.** Add an `ai:` block in `homestead.yaml` or pass `--ai-prompt` in the CLI to classify, mutate, or propose records automatically. See [Hooks, actions, and schedules](automation.md).
- **Scheduled drafts.** Generate weekly digests or triage queues on a cron schedule with `ai.mode: propose`.
- **MCP `ai_generate` tool.** Authorized MCP clients with the `ai:use` scope can call brokered AI through MCP.

---

## Permissions, `local_only` privacy locks, and daily quotas

- **Required scopes.**
  - `ai:use` grants text generation, classification, structured extraction, and OpenAI proxy access.
  - `ai:vision` lets callers pass `blobs/{id}` images and PDFs to the `vision` tier. Homestead also checks `ai:use` and `blobs:read` on every referenced blob.
- **Per-app `local_only` lock.** Configure `local_only: true` via `GET /v1/apps/{id}/ai-policy`, `PATCH /v1/apps/{id}/ai-policy`, or `ai_policy:` in `homestead.yaml`. If the requested tier routes to a cloud provider, Homestead refuses the request instead of sending private data off-machine.
- **Daily budgets and auditing.** Cap `daily_call_limit` and `daily_token_limit` per app. Exceeding either cap returns `429 quota_exceeded`. Every call logs the actor, tier, provider kind (`local` or `cloud`), token usage, latency, and outcome.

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
> Pass a JSON `schema` when extracting structured fields. Reference uploaded files with `blobs: ["blobs/bl_..."]` instead of inline base64 so Homestead checks `blobs:read` and `ai:vision` and streams bytes directly.

---

## Next steps

<!-- cards:start -->
- [Hooks, actions, and schedules](automation.md): Use brokered AI directly inside `before_*` hooks, Custom Actions, and cron schedules.
- [Recipes and cookbook](recipes.md): Copy the Receipt OCR and Nightly AI Digest blueprints.
- [Troubleshooting and FAQ](troubleshooting.md): Fix Ollama or LM Studio connectivity and `local_only` blocks.
<!-- cards:end -->

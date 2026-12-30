---
name: homestead-handlers-and-ai
description: Configures Homestead lifecycle hooks (before_*, after_*, after_proposal_*, auth_*), typed custom actions, proactive schedules, language-agnostic Pull Workers, declarative ai handlers, cross-collection links, blob inspection, and brokered hs.ai calls via @myhomestead/sdk or the homestead CLI.
---

Homestead provides language-agnostic **Lifecycle Hooks, Custom Actions, and Schedules** (via Pull Workers, HMAC-signed HTTP webhooks, or declarative zero-worker `ai:` blocks) and brokered **local-first AI (`hs.ai`)** over AEP REST, CLI, and `@myhomestead/sdk`.

## 1. Workers, Lifecycle Hooks & Custom Actions

Create a Pull Worker (no public ports or inbound firewalls required) and bind hooks or Custom Actions to it:

```sh
homestead worker create billing-worker --name "Billing Worker"
homestead hook create --collection invoices --event before_update --worker billing-worker
homestead action create --name void --scope record --collection invoices --worker billing-worker \
  --allow-cel 'actor.is_authenticated == true' \
  --require-proposal-cel 'actor.is_agent == true'
```

Run the worker in TypeScript/Node.js with `@myhomestead/sdk` using the fluent builder:

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({ url: "http://localhost:8787" });
const worker = hs
  .worker("billing-worker", {
    token: process.env.HOMESTEAD_WORKER_TOKEN!,
  })
  .beforeUpdate("invoices", async (ctx) => {
    if (Number((ctx.next as Record<string, unknown>).total) < 0) {
      return { decision: "reject", status: 422, detail: "Total must be >= 0" };
    }
    return { decision: "allow" };
  })
  .afterCreate("invoices", async (ctx) => {
    // Scoped Homestead client is attached when hook token_mode is "scoped" or "delegated_actor"
    if (ctx.hs) {
      await ctx.hs.collection("audit_logs").create({ invoice_id: ctx.record_id });
    }
    return { logged: true };
  })
  .onAuthInviteCreated(async (ctx) => {
    // Deliver invite email via Resend / Postmark / SES using ctx.verification_token + ctx.metadata
    return { delivered: true };
  })
  .action("invoices:void", async (ctx) => {
    return { voided: true, record_id: ctx.record_id };
  });

await worker.start();
```

### Key rules and guardrails

- **`before_*` hooks (`before_create`, `before_update`, `before_delete`):**
  - Run synchronously before commit and return `{ decision: "allow" | "mutate" | "reject" | "require_proposal", ... }`.
  - Returning `"mutate"` requires the modified keys to be allowlisted in `mutates_fields`.
  - Returning `"require_proposal"` requires `can_require_proposal: true` on the hook.
- **`after_*` hooks (`after_create`, `after_update`, `after_delete`, `after_proposal_create`, `after_proposal_decide`):**
  - Enqueued atomically inside the same SQLite write transaction (transactional outbox) with lease fencing, exponential backoff retries, and dead-letter replay (`homestead invocation replay <id>`).
  - Self-trigger loops are suppressed by default via `actor.origin_hook` and `actor.trigger_depth` (unless `allow_self_trigger: true`).
- **`auth_*` hooks (`auth_invite_created`, `auth_password_reset_requested`, `auth_email_verification_requested`):**
  - Target `collection: "auth"` with `pull` or `http` transport only (`ai` transport is rejected).
  - Receive the one-time secret in `ctx.verification_token` (separate from `ctx.hs` API Bearer token) and scrub it in SQLite on terminal completion.
- **Custom Actions:**
  - Expose typed AEP routes (`POST /v1/{collection}:{action}`, `POST /v1/{collection}/{id}:{action}`, `POST /v1/actions/{id}:invoke`), live OpenAPI 3.1 entries, and dynamic `action_*` MCP tools automatically when `expose_mcp: true`.

## 2. Declarative Zero-Worker `ai:` Handlers

For hooks, actions, or cron schedules that only need an LLM call (extraction, classification, drafting a Proposal), declare an `ai:` block in `homestead.yaml` instead of hosting a worker process:

```yaml
hooks:
  extract-receipt:
    collection: receipts
    event: after_create
    ai:
      tier: vision        # fast | smart | vision
      mode: mutate        # output | mutate | propose | record_create
      blob_fields: [file]
      prompt: "Extract merchant, date, and total cents from this receipt."
      output_schema:
        type: object
        required: [merchant, total_cents]
        properties:
          merchant: { type: string }
          total_cents: { type: integer }
```

## 3. Client SDK (`@myhomestead/sdk`)

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({
  url: "http://localhost:8787",
  token: process.env.HOMESTEAD_TOKEN,
});

await hs.collection("tasks").list({ filter: 'done == false', expand: ["assignee"] });
await hs.links.create("invoices/in1", "for_project", "projects/pr1");
await hs.blobs.upload(file);
```

## 4. Brokered Local-First AI (`hs.ai`)

Use Homestead's configured local (Ollama / LM Studio) or optional cloud AI provider with privacy locks and daily quotas:

```ts
if (await hs.ai.available()) {
  const { data } = await hs.ai.extract({
    tier: "vision",
    blobs: [record.file], // pass blob paths by reference — never base64
    prompt: "Extract merchant, date, and total.",
    schema: {
      type: "object",
      required: ["merchant", "total"],
      properties: { merchant: { type: "string" }, total: { type: "number" } },
    },
  });
}
```

Available methods: `hs.ai.{available, capabilities, generate, stream, classify, extract}(...)`.

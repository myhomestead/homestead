---
name: homestead-handlers-and-ai
description: Configures Homestead lifecycle hooks, typed custom actions, language-agnostic Pull Workers, cross-collection links, blob inspection, and brokered hs.ai calls via @myhomestead/sdk or the homestead CLI.
---

Homestead provides language-agnostic **Lifecycle Hooks & Custom Actions** (via Pull Workers or signed HTTP webhooks) and brokered **local-first AI (`hs.ai`)** over AEP REST, CLI, and `@myhomestead/sdk`.

## 1. Workers, Lifecycle Hooks & Custom Actions

Create a Pull Worker (no public ports or inbound firewalls required) and bind `before_*` / `after_*` hooks or typed Custom Actions to it:

```sh
homestead worker create billing-worker --name "Billing Worker"
homestead hook create --collection invoices --event before_update --worker billing-worker
homestead action create --name void --scope record --collection invoices --worker billing-worker \
  --allow-cel 'actor.is_authenticated == true' \
  --require-proposal-cel 'actor.is_agent == true'
```

Run the worker in TypeScript/Node.js with `@myhomestead/sdk`:

```ts
import { createClient } from "@myhomestead/sdk";

const hs = createClient({ url: "http://localhost:8787" });
const worker = hs.worker({
  workerId: "billing-worker",
  workerToken: process.env.HOMESTEAD_WORKER_TOKEN!,
  handlers: {
    "before_update:invoices": async (ctx) => {
      if (ctx.next.total < 0) return { decision: "reject", message: "Total must be >= 0" };
      return { decision: "allow" };
    },
    "action:invoices-void": async (ctx) => {
      return { voided: true, record_id: ctx.record_id };
    },
  },
});

await worker.start();
```

- `before_*` hooks return `{ decision: "allow" | "mutate" | "reject" | "require_proposal", ... }`.
- `after_*` hooks run asynchronously from a transactional SQLite outbox with lease fencing, exponential backoff retries, and dead-letter replay (`homestead invocation replay <id>`).
- Custom Actions expose typed AEP endpoints (`POST /v1/{collection}:{action}`, `POST /v1/{collection}/{id}:{action}`, `POST /v1/actions/{id}:invoke`), live OpenAPI 3.1 entries, and MCP tools automatically.

## 2. Client SDK (`@myhomestead/sdk`)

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

## 3. Brokered Local-First AI (`hs.ai`)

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

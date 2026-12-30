# Pull Workers & Webhooks

When a hook, Custom Action, or cron schedule needs custom code—calling Stripe, sending email, querying an internal database, or running Python ML—connect a **Pull Worker** (outbound long-poll, zero open ports) or a **Direct HTTP Webhook** (HMAC-SHA256 signed).

Both transports receive the exact same JSON envelope and share Homestead's transactional outbox, automatic retries, and dead-letter replay.

---

## 1. Pull Workers (Zero Public Ports)

A **Pull Worker** connects *outbound* to Homestead over standard HTTP long-poll using a dedicated `hbw_` token. It works behind home NAT, corporate firewalls, Docker networks, or on a developer laptop—with zero ngrok tunnels or inbound firewall rules.

<!-- steps:start -->
1. ### Create a Worker Identity

   ```sh
   # Prints a one-time hbw_ worker token — save it in your environment
   homestead worker create payout-worker --name "Payout Worker"
   ```

   *(Or declare `workers: { payout-worker: { display_name: Payout Worker } }` in `homestead.yaml` and rotate/mint its token via `homestead worker rotate-token payout-worker`.)*

2. ### Attach a Hook or Action to the Worker

   ```sh
   homestead hook create \
     --id expense-payout \
     --collection expenses \
     --event after_update \
     --worker payout-worker \
     --filter-cel 'next.status == "approved" && next.payout_status != "paid"' \
     --token-mode scoped \
     --scopes "expenses:write,payouts:write"
   ```

3. ### Run the Worker Process (`@myhomestead/sdk`)

   ```ts
   import { createClient, HomesteadError } from "@myhomestead/sdk";

   const hs = createClient({ url: "http://localhost:8787" });
   const worker = hs.worker("payout-worker", {
     token: process.env.HOMESTEAD_WORKER_TOKEN,
     concurrency: 4,
   });

   // Synchronous before_update validator (can allow, mutate, reject, or require_proposal)
   // Note: set `can_require_proposal: true` on the hook if it may return `require_proposal`.
   worker.beforeUpdate("expenses", async (ctx) => {
     if (ctx.next.amount > 10_000) {
       return {
         decision: "reject",
         status: 422,
         title: "Expense exceeds hard limit",
         detail: "Expenses over $10,000 require manual wire transfer.",
       };
     }
     return { decision: "allow" };
   });

   // Durable after_update side effect (automatically retried on error)
   worker.afterUpdate("expenses", async (ctx) => {
     // Pass immutable `ctx.invocation_id` as the record ID so retries never double-create
     try {
       await ctx.hs!.collection("payouts").create(
         {
           invocation_id: ctx.invocation_id,
           expense: ctx.record.path,
           amount: ctx.record.amount,
           status: "paid",
         },
         { id: ctx.invocation_id },
       );
     } catch (err) {
       if (!(err instanceof HomesteadError && err.status === 409)) throw err;
     }

     await ctx.hs!.collection("expenses").update(ctx.record.path, {
       payout_status: "paid",
     });
   });

   // Custom Action handler
   worker.action("expenses:export_csv", async (ctx) => {
     return { output: { url: "https://..." } };
   });

   await worker.start();
   ```
<!-- steps:end -->

### Pull Worker Protocol for Any Language (Python, Go, Rust)

Because Pull Workers speak plain JSON over HTTP, you can write a worker in any language using four routes (authenticated with `Authorization: Bearer hbw_...`):

| Route | Purpose |
| --- | --- |
| `POST /v1/workers/{id}:poll` | Long-poll for leased invocations (`{ max_items, wait_ms, lease_seconds }`). |
| `POST /v1/invocations/{id}:heartbeat` | Extend the lease (`{ lease_token, lease_seconds }`) during long jobs. |
| `POST /v1/invocations/{id}:complete` | Report success (`{ lease_token, result }`). |
| `POST /v1/invocations/{id}:fail` | Report failure (`{ lease_token, error, retryable }`). |

> [!TIP]
> **Fast-fail for synchronous hooks:** If no Pull Worker is online for a `fail_closed` synchronous `before_*` hook, Homestead fails fast with `503 Service Unavailable` instead of blocking the client until `timeout_ms`. Check online status anytime with `homestead worker list`.

---

## 2. Direct HTTP Webhooks (HMAC-SHA256 Signed)

For serverless endpoints (Cloudflare Workers, AWS Lambda, Vercel Functions, or internal microservices), attach a hook, action, or schedule with `--url` and `--secret`:

```sh
homestead hook create \
  --id notify-billing \
  --collection invoices \
  --event after_create \
  --url "https://hooks.example.com/homestead" \
  --secret "$WEBHOOK_SECRET"
```

### Verifying Webhook Signatures

Every HTTP delivery includes:
- `X-Homestead-Invocation-Id`: immutable deduplication key (identical across retries)
- `X-Homestead-Timestamp`: Unix epoch seconds
- `X-Homestead-Signature`: `t=<ts>,v1=<hex hmac-sha256(secret, "{ts}.{raw_body}")>`

Verify the signature against the **raw request body** and reject stale timestamps (e.g. > 5 minutes old):

```ts
import { createHmac, timingSafeEqual } from "node:crypto";

export function verifyHomesteadSignature(
  rawBody: string,
  sigHeader: string,
  secret: string,
): boolean {
  const parts = Object.fromEntries(sigHeader.split(",").map((p) => p.split("=")));
  const ts = parts.t;
  const sig = parts.v1;
  if (!ts || !sig) return false;
  if (Math.abs(Date.now() / 1000 - Number(ts)) > 300) return false;

  const expected = createHmac("sha256", secret)
    .update(`${ts}.${rawBody}`)
    .digest("hex");

  return timingSafeEqual(Buffer.from(sig, "hex"), Buffer.from(expected, "hex"));
}
```

### SSRF & Local Dev Rules

- Direct HTTP URLs must use **`https://`** by default, and link-local cloud metadata IPs (`169.254.169.254`, etc.) are blocked.
- For local webhook testing against `http://localhost:...`, start Homestead with `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS=1`.

---

## 3. Invocation Envelope, Retries & Dead-Letter Replay

Both Pull Workers and HTTP webhooks receive the same JSON envelope:

```json
{
  "invocation_id": "inv_8f3k2m",
  "lease_token": "lt_...",
  "kind": "after_update",
  "attempt": 1,
  "deadline_time": "2026-12-29T18:05:00Z",
  "collection": "expenses",
  "record_id": "exp-laptop",
  "path": "expenses/exp-laptop",
  "actor": { "principal": "users/maria", "is_agent": false },
  "before": { "status": "submitted", "amount": 1850 },
  "record": { "status": "approved", "amount": 1850 },
  "changed_fields": ["status"],
  "api_base_url": "http://127.0.0.1:8787",
  "token": "hbi_..."
}
```

### Idempotency & At-Least-Once Delivery

- Async hooks (`after_*`, `after_proposal_*`) are enqueued in the **same SQLite transaction** as the committed write—never lost on crash.
- Failed attempts retry automatically with exponential backoff up to `max_attempts` (default `5` for hooks, `3` for actions/schedules) while preserving the **exact same `invocation_id`**.
- Always pass `invocation_id` as your external idempotency key (Stripe `Idempotency-Key`, ledger unique key, etc.) so retries never duplicate side effects.

### Inspecting & Replaying Dead-Letter Invocations

When a job exhausts `max_attempts`, it moves to `dead_letter` for inspection and manual replay:

```sh
# List failed / dead-letter invocations
homestead invocation list --status dead_letter

# Inspect full error details and payload
homestead invocation get inv_8f3k2m

# Replay after fixing the downstream outage
homestead invocation replay inv_8f3k2m
```

---

## Next Steps

<!-- cards:start -->
- [Hooks, Actions & Schedules](automation.md) — Configure `before_*`, `after_*`, Custom Actions, and cron schedules.
- [Brokered AI & OpenAI Proxy](ai.md) — Call `ctx.hs.ai.*` inside Pull Workers without distributing raw LLM keys.
- [Tutorial: Expense Approval Agent](tutorial.md) — See a complete retry-safe Pull Worker run live in 60 seconds.
<!-- cards:end -->

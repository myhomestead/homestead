# Pull Workers and webhooks

When a hook, Custom Action, or cron schedule needs custom code (such as calling Stripe, sending email, or running Python ML), connect a Pull Worker or a Direct HTTP webhook.

Both transports receive the same JSON envelope and share Homestead's transactional outbox, exponential backoff retries, and dead-letter replay.

---

## Run an outbound Pull Worker (no open ports)

A Pull Worker connects outbound to Homestead over HTTP long-poll using an `hbw_` token. It runs behind NAT, firewalls, Docker networks, or on a laptop with no inbound ports or tunnels.

<!-- steps:start -->
1. ### Create a worker identity

   ```sh
   # Prints a one-time hbw_ worker token. Save it in your environment.
   homestead worker create payout-worker --name "Payout Worker"
   ```

   If you declare `workers: { payout-worker: { display_name: Payout Worker } }` in `homestead.yaml`, mint or rotate its token with `homestead worker rotate-token payout-worker`.

2. ### Attach a hook or action to the worker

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

3. ### Start the worker process (`@myhomestead/sdk`)

   ```ts
   import { createClient, HomesteadError } from "@myhomestead/sdk";

   const hs = createClient({ url: "http://localhost:8787" });
   const worker = hs.worker("payout-worker", {
     token: process.env.HOMESTEAD_WORKER_TOKEN,
     concurrency: 4,
   });

   // Synchronous before_update validator (allow, mutate, reject, or require_proposal).
   // Set can_require_proposal: true on the hook if it may return require_proposal.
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

   // Durable after_update handler (automatically retried on error)
   worker.afterUpdate("expenses", async (ctx) => {
     // Pass immutable ctx.invocation_id as the record ID so retries never double-create.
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

### Pull Worker HTTP protocol for any language

The [Go expense worker](https://github.com/myhomestead/homestead/tree/main/examples/expense-approval-agent#run-the-pull-worker-in-go) shows how to poll, recheck an approval and deduplicate retries using only `net/http` and the Go standard library. It uses the worker token for leases and the scoped invocation token for record writes.

Write a Pull Worker in Python, Go, Rust, or any other language using four JSON routes authenticated with `Authorization: Bearer hbw_...`:

| Route | Purpose |
| --- | --- |
| `POST /v1/workers/{id}:poll` | Long-poll for leased invocations (`{ max_items, wait_ms, lease_seconds }`). |
| `POST /v1/invocations/{id}:heartbeat` | Extend the active lease (`{ lease_token, lease_seconds }`) during long jobs. |
| `POST /v1/invocations/{id}:complete` | Report completion (`{ lease_token, result }`). |
| `POST /v1/invocations/{id}:fail` | Report failure (`{ lease_token, error, retryable }`). |

> [!TIP]
> If no Pull Worker is online for a `fail_closed` synchronous `before_*` hook, Homestead returns `503 Service Unavailable` immediately instead of waiting for `timeout_ms`. Check online status with `homestead worker list`.

---

## Send signed HTTP webhooks

For serverless endpoints (Cloudflare Workers, AWS Lambda, Vercel Functions, or internal services), attach a hook, action, or schedule with `--url` and `--secret`:

```sh
homestead hook create \
  --id notify-billing \
  --collection invoices \
  --event after_create \
  --url "https://hooks.example.com/homestead" \
  --secret "$WEBHOOK_SECRET"
```

### Verify webhook signatures

Every HTTP delivery includes three headers:
- `X-Homestead-Invocation-Id` carries the immutable deduplication key (unchanged across retries).
- `X-Homestead-Timestamp` carries Unix epoch seconds.
- `X-Homestead-Signature` carries `t=<ts>,v1=<hex hmac-sha256(secret, "{ts}.{raw_body}")>`.

Verify the signature against the raw request body and reject timestamps older than 5 minutes:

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

### SSRF protection and local development

Direct HTTP URLs must use `https://` by default, and link-local cloud metadata IPs (`169.254.169.254`) are blocked. To test webhooks against `http://localhost` during local development, start Homestead with `HOMESTEAD_ALLOW_LOCAL_HOOK_URLS=1`.

---

## Invocation envelope, retries, and dead-letter replay

Both Pull Workers and HTTP webhooks receive the same JSON payload:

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

### Idempotency and at-least-once delivery

- Homestead enqueues async hooks (`after_*` and `after_proposal_*`) in the same SQLite transaction as the committed write.
- Failed attempts retry with exponential backoff up to `max_attempts` (default `5` for hooks, `3` for actions and schedules) with the same `invocation_id`.
- Pass `invocation_id` as your external idempotency key (such as a Stripe `Idempotency-Key` or deterministic record ID) so retries never duplicate side effects.

### Inspect and replay dead-letter invocations

When an invocation exhausts `max_attempts`, Homestead marks it `dead_letter` for inspection and manual replay:

```sh
# List dead-letter invocations
homestead invocation list --status dead_letter

# Inspect full error details and payload
homestead invocation get inv_8f3k2m

# Replay after fixing the downstream outage
homestead invocation replay inv_8f3k2m
```

---

## Next steps

<!-- cards:start -->
- [Hooks, actions, and schedules](automation.md): Configure `before_*`, `after_*`, Custom Actions, and cron schedules.
- [Brokered AI and OpenAI proxy](ai.md): Call `ctx.hs.ai.*` inside Pull Workers without distributing LLM keys.
- [Tutorial: Expense approval agent](tutorial.md): Watch a retry-safe Pull Worker run live in 60 seconds.
<!-- cards:end -->

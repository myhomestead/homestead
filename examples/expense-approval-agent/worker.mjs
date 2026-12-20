// Pull Worker for the Homestead Expense Approval Agent example.
//
// Handles two hooks on `workers/payout-worker`:
//   1. `before_update` on `expenses` (`recheck_on_approval: true`):
//      Enforces a $5,000 hard cap and stamps `policy_check: "rechecked_on_approval"`
//      when re-evaluated during human approval.
//   2. `after_update` on `expenses`:
//      Demonstrates at-least-once delivery safety by optionally simulating a transient
//      503 gateway timeout on attempt 1, then deduplicating on retry using `ctx.invocation_id`.
//
// Usage (standalone):
//   HOMESTEAD_URL=http://127.0.0.1:8787 HOMESTEAD_WORKER_TOKEN=hbw_... node examples/expense-approval-agent/worker.mjs
import { fileURLToPath } from "node:url";
import { createClient } from "../../sdk/js/homestead.js";

/**
 * Creates a configured Pull Worker runner along with an event log for inspection/testing.
 */
export function createExpenseWorker({
  url,
  workerToken,
  simulateTransientFailure = true,
  waitMs = 400,
  onLog = () => {},
}) {
  const client = createClient({ url, token: workerToken, offline: false });
  const events = [];
  const failedOnceFor = new Set();

  const runner = client.worker("payout-worker", {
    token: workerToken,
    waitMs,
    maxItems: 4,
    leaseSeconds: 30,
    onError: (err) => {
      events.push({ type: "poll_error", message: err?.message || String(err) });
    },
  });

  runner.beforeUpdate("expenses", async (ctx) => {
    const next = ctx.next || {};
    const isRecheck = Boolean(ctx.approval_recheck);
    events.push({
      type: "before_update",
      invocation_id: ctx.invocation_id,
      record_id: ctx.record_id,
      approval_recheck: isRecheck,
      amount: next.amount,
    });

    if (typeof next.amount === "number" && next.amount > 5000) {
      onLog(`[worker] Rejecting expenses/${ctx.record_id}: amount $${next.amount} exceeds $5,000 cap`);
      return {
        decision: "reject",
        status: 422,
        detail: `Expense amount $${next.amount} exceeds $5,000 policy cap`,
      };
    }

    if (isRecheck) {
      onLog(`[worker] Rechecked expenses/${ctx.record_id} on human approval — stamping policy_check`);
      return {
        decision: "mutate",
        patch: { policy_check: "rechecked_on_approval" },
      };
    }

    return { decision: "allow" };
  });

  runner.afterUpdate("expenses", async (ctx) => {
    const invId = ctx.invocation_id;
    const attempt = ctx.attempt || 1;
    const rec = ctx.record || ctx.next || {};
    const hs = ctx.hs || ctx.hb;

    events.push({
      type: "after_update_received",
      invocation_id: invId,
      record_id: ctx.record_id,
      attempt,
    });

    // Demonstrate durable retry on transient downstream failure (attempt 1 fails with retryable 503).
    if (simulateTransientFailure && attempt === 1 && !failedOnceFor.has(invId)) {
      failedOnceFor.add(invId);
      onLog(`[worker] Attempt ${attempt} for ${invId}: simulated payment gateway 503 (will retry)`);
      const err = new Error("Simulated payment gateway timeout on attempt 1");
      err.status = 503;
      err.retryable = true;
      throw err;
    }

    try {
      // Deduplicate using `invocation_id` so repeated deliveries never double-pay!
      const existing = await hs.collection("payouts").list({
        filter: `invocation_id == "${invId}"`,
      });
      if (existing.results.length > 0) {
        onLog(`[worker] Deduplicated ${invId}: payout ${existing.results[0].path} already exists`);
        events.push({
          type: "payout_deduplicated",
          invocation_id: invId,
          payout_path: existing.results[0].path,
          attempt,
        });
        return { status: "deduplicated", payout: existing.results[0].path };
      }

      const payout = await hs.collection("payouts").create({
        invocation_id: invId,
        expense: rec.path || `expenses/${ctx.record_id}`,
        amount: rec.amount,
        status: "paid",
        attempts_seen: attempt,
        owner: "groups/finance",
      });

      // Update expense payout_status (hook loop suppression prevents self-triggering).
      await hs.collection("expenses").update(ctx.record_id, {
        payout_status: "paid",
      });

      onLog(`[worker] Attempt ${attempt} for ${invId}: created ${payout.path} ($${rec.amount}) and marked expenses/${ctx.record_id} paid`);
      events.push({
        type: "payout_completed",
        invocation_id: invId,
        record_id: ctx.record_id,
        payout_path: payout.path,
        attempt,
      });

      return { status: "paid", payout: payout.path, attempt };
    } catch (err) {
      onLog(`[worker] Attempt ${attempt} for ${invId} failed (${err?.status ?? "err"}): ${err?.message || err}`);
      throw err;
    }
  });

  return { runner, events };
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const url = process.env.HOMESTEAD_URL || "http://127.0.0.1:8787";
  const workerToken = process.env.HOMESTEAD_WORKER_TOKEN;
  if (!workerToken) {
    console.error("Set HOMESTEAD_WORKER_TOKEN (printed by setup.mjs) before running worker.mjs.");
    process.exit(1);
  }
  const { runner } = createExpenseWorker({
    url,
    workerToken,
    simulateTransientFailure: process.env.SIMULATE_FAILURE !== "0",
    onLog: (line) => console.log(line),
  });
  process.on("SIGINT", () => runner.stop());
  process.on("SIGTERM", () => runner.stop());
  console.log(`Starting Pull Worker "payout-worker" against ${url}...`);
  await runner.start();
}

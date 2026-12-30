# Tutorial: Expense Approval Agent

In 10 minutes, you will run Homestead's flagship agentic workflow end-to-end against a real local binary and see how every layer works together:

- **Declarative Blueprint (`homestead.yaml`)** defining `expenses` and `payouts`, `groups/finance`, an agent, a Pull Worker, and two lifecycle hooks.
- **Field redaction** hiding `internal_audit_note` from the agent across REST, MCP, SSE, and search.
- **Tri-state writes** where an \$18 coffee receipt commits immediately (`200 OK`), while approving a \$1,850 laptop pauses for Finance review (`202 Accepted`).
- **Human approval + `recheck_on_approval`** re-validating the \$5,000 budget ceiling right before commit.
- **Retry-safe Pull Worker** simulating a transient `503` payment gateway failure and deduplicating cleanly using the immutable `invocation_id`.

---

## Run the Whole Loop in 60 Seconds

With `homestead` installed on your `PATH`, clone the repo (or run from your checkout) and execute the self-contained demo script. It spawns a temporary Homestead server automatically:

```sh
node examples/expense-approval-agent/demo.mjs
```

Want to inspect the collections, CEL policies, and **Review Inbox** live in your browser instead? Boot the same Blueprint with one command:

```sh
homestead up examples/expense-approval-agent --open
```

---

## Step-by-Step Walkthrough

Here is what happens behind the scenes in [`examples/expense-approval-agent/`](../examples/expense-approval-agent/README.md).

<!-- steps:start -->
1. ### Declare the Collections, Policies, and Hooks

   [`homestead.yaml`](../examples/expense-approval-agent/homestead.yaml) defines the entire backend in one file:

   ```yaml
   collections:
     expenses:
       fields:
         - { name: merchant, kind: string, required: true }
         - { name: amount, kind: number, required: true, minimum: 0 }
         - { name: category, kind: enum, values: [meals, travel, software, hardware, other], default: other }
         - { name: status, kind: enum, values: [submitted, approved, rejected], default: submitted }
         - { name: payout_status, kind: enum, values: [unpaid, paid], default: unpaid }
         - { name: policy_check, kind: string }
         - { name: internal_audit_note, kind: string }
       policy:
         default_posture: owner_and_grants
         update:
           require_proposal: 'actor.is_agent && ("status" in changed_fields || next.amount > 100)'
         delete:
           require_proposal: "actor.is_agent"
         approve:
           allow: 'in_group(actor, "groups/finance") && next.amount <= 5000'
         fields:
           internal_audit_note:
             read: "!actor.is_agent"
             write: "!actor.is_agent"
   ```

   Notice how every guarantee lives in the database policy—not in fragile prompt instructions:
   - Agents can never read or write `internal_audit_note`.
   - Routine edits under \$100 (like categorizing a coffee receipt) commit immediately.
   - Any agent edit touching `status` or exceeding \$100 requires a Finance reviewer to approve.

2. ### The Agent Reads `expenses` over MCP (with Automatic Redaction)

   The agent connects to `/mcp` using its scoped token (`expenses:write`) and calls `list_records`:

   ```json
   {
     "collection": "expenses",
     "max_page_size": 20
   }
   ```

   Homestead evaluates `actor.is_agent == true` for every MCP request and strips `internal_audit_note` before serializing the response. Even if the agent tries `?filter=internal_audit_note.contains("fraud")` over REST or calls `search_records`, Permissions v2 prevents side-channel leaks.

3. ### Routine Edit (`200 OK`) vs. Consequential Write (`202 Accepted`)

   First, the agent categorizes an \$18 coffee expense (`category: "meals"`). Because `status` did not change and `next.amount <= 100`, Homestead commits immediately and returns **`200 OK`**.

   Next, the agent tries to approve a \$1,850 laptop (`status: "approved"`). Homestead evaluates `update.require_proposal`, stages `proposals/{id}`, and returns **`202 Accepted`** with an AEP-151 Operation:

   ```json
   {
     "path": "operations/op_9f3k2m",
     "done": false,
     "metadata": {
       "kind": "proposal_approval",
       "proposal": "proposals/pr_8a1b",
       "actor": "apps/expense-agent",
       "reason": "policy rule: actor.is_agent && (\"status\" in changed_fields || next.amount > 100)"
     }
   }
   ```

   If the agent attempts to call `POST /v1/proposals/pr_8a1b:approve` itself, Homestead unconditionally rejects it with **`403 Forbidden`**—agents can never self-approve.

4. ### Finance Approves — and `recheck_on_approval` Re-Validates

   A member of `groups/finance` opens the Console **Review Inbox** (`#/inbox`)—or runs `homestead proposal approve pr_8a1b`—and approves the diff.

   Because the `expense-approval-recheck` `before_update` hook has `recheck_on_approval: true`, Homestead invokes the Pull Worker **again right before commit**. The worker verifies that the \$5,000 policy cap still holds (catching any changes that occurred while the proposal sat in the queue) and mutates `policy_check: "rechecked_on_approval"`.

   Homestead then commits the updated expense and atomically enqueues the `after_update` payout hook inside the **same SQLite transaction**.

5. ### The Pull Worker Handles a Simulated `503` Crash Without Double-Paying

   [`worker.mjs`](../examples/expense-approval-agent/worker.mjs) polls Homestead outbound with its `hbw_` token (no public webhook URL needed). To prove durability, it intentionally fails attempt 1 with a simulated payment gateway `503`:

   ```ts
   worker.afterUpdate("expenses", async (ctx) => {
     if (ctx.attempt === 1) {
       throw new Error("Simulated 503 payment gateway timeout");
     }

     // Idempotent payout keyed on the immutable `ctx.invocation_id` (409 = already created)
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
   ```

   Homestead retries automatically with exponential backoff and delivers the **exact same `invocation_id`**. Attempt 2 records the payout once and marks the expense `paid`.

6. ### Inspect the Unified Activity Trail

   [`activity.mjs`](../examples/expense-approval-agent/activity.mjs) stitches together Proposals, Operations, Record Revisions (`{path}/revisions`), and Worker Invocations into one audit report showing:
   - What the agent requested and why policy escalated it
   - Which human approved it (and whether they edited fields inline)
   - Every revision of the expense record
   - Both attempts of the downstream payout worker
<!-- steps:end -->

---

## Run Against a Live Server (4-Terminal Interactive Mode)

Want to step through each component manually and watch the Console update in real time?

```sh
# Terminal 1: Start Homestead (note the printed Setup code)
homestead serve

# Terminal 2: Run repeatable API setup (prints agent & worker tokens)
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_SETUP_CODE=<printed-code> \
  node examples/expense-approval-agent/setup.mjs

# Terminal 3: Start the Pull Worker
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_WORKER_TOKEN=hbw_... \
  node examples/expense-approval-agent/worker.mjs

# Terminal 4: Run the scripted agent workflow
HOMESTEAD_URL=http://localhost:8787 node examples/expense-approval-agent/demo.mjs
```

---

## Explore the Source Files

- [`homestead.yaml`](../examples/expense-approval-agent/homestead.yaml) — Declarative Blueprint manifest
- [`setup.mjs`](../examples/expense-approval-agent/setup.mjs) — Repeatable API setup script
- [`worker.mjs`](../examples/expense-approval-agent/worker.mjs) — Retry-safe Pull Worker with `recheck_on_approval`
- [`activity.mjs`](../examples/expense-approval-agent/activity.mjs) — Unified audit trail helper
- [`demo.mjs`](../examples/expense-approval-agent/demo.mjs) — End-to-end runnable demo
- [`demo.test.mjs`](../examples/expense-approval-agent/demo.test.mjs) — Automated Node regression test (`node --test examples/expense-approval-agent/demo.test.mjs`)

## Next Steps

<!-- cards:start -->
- [How Homestead Works](how-it-works.md) — Learn the request pipeline and architectural tradeoffs.
- [Human-in-the-Loop Approvals](approvals.md) — Add revision loops (`needs_revision`), Slack approvals, and custom `policy.approve` rules.
- [Pull Workers & Webhooks](workers.md) — Write durable workers in TypeScript, Python, Go, or Rust.
<!-- cards:end -->

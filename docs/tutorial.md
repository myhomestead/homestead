# Tutorial: Expense approval agent

In 10 minutes, you will run Homestead's expense approval demo against a local binary and inspect each step.

You will see five features work together:
- A `homestead.yaml` Blueprint that creates `expenses`, `payouts`, `groups/finance`, an agent, a Pull Worker, and two hooks
- Field redaction that strips `internal_audit_note` from agent responses across REST, MCP, SSE, and search
- Tri-state writes where an \$18 coffee receipt commits (`200 OK`) and a \$1,850 laptop pauses for Finance review (`202 Accepted`)
- A `recheck_on_approval` hook that re-checks the \$5,000 budget ceiling before an approved change commits
- A retry-safe Pull Worker that recovers from a simulated `503` gateway error using the immutable `invocation_id`

---

## Run the demo in 60 seconds

Make sure `homestead` is on your `PATH`. From a checkout of the repository, run the automated demo script. It spawns a temporary Homestead server and prints every step:

```sh
node examples/expense-approval-agent/demo.mjs
```

To inspect the collections, CEL policies, and **Review Inbox** in your browser instead, boot the same Blueprint with `homestead up`:

```sh
homestead up examples/expense-approval-agent --open
```

---

## Step-by-step walkthrough

Each step below maps to the source files in [`examples/expense-approval-agent/`](../examples/expense-approval-agent/README.md).

<!-- steps:start -->
1. ### Declare collections, policies, and hooks

   [`homestead.yaml`](../examples/expense-approval-agent/homestead.yaml) declares the schema, permissions, and automation in one file:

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

   Homestead enforces three guarantees at the database layer:
   - Agents cannot read or write `internal_audit_note`.
   - Routine edits at or below \$100 commit immediately.
   - Any agent edit that changes `status` or sets `amount` above \$100 requires approval from a member of `groups/finance`.

2. ### Read expenses over MCP with automatic redaction

   The agent connects to `/mcp` with its `expenses:write` token and calls `list_records`:

   ```json
   {
     "collection": "expenses",
     "max_page_size": 20
   }
   ```

   Homestead sets `actor.is_agent` to `true` on every `/mcp` call and removes `internal_audit_note` before returning the records. Filter queries and `search_records` follow the same redaction rule.

3. ### Compare a routine write (`200 OK`) with a gated write (`202 Accepted`)

   First, the agent updates an \$18 coffee receipt to `category: "meals"`. Because `status` did not change and `next.amount <= 100`, Homestead commits the edit and returns `200 OK`.

   Next, the agent tries to set `status: "approved"` on a \$1,850 laptop. Homestead matches `update.require_proposal`, stages `proposals/{id}`, and returns `202 Accepted` with an AEP-151 Operation:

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

   If the agent calls `POST /v1/proposals/pr_8a1b:approve` itself, Homestead returns `403 Forbidden`. Agents cannot approve proposals.

4. ### Approve as Finance and run `recheck_on_approval`

   A member of `groups/finance` opens **Review Inbox** (`#/inbox`) or runs `homestead proposal approve pr_8a1b`.

   Because `expense-approval-recheck` sets `recheck_on_approval: true`, Homestead runs that `before_update` hook again right before commit. The worker verifies that the \$5,000 ceiling still holds and writes `policy_check: "rechecked_on_approval"`.

   Homestead commits the expense and enqueues the `after_update` payout job in the same SQLite transaction.

5. ### Recover from a `503` worker crash without double-paying

   [`worker.mjs`](../examples/expense-approval-agent/worker.mjs) polls Homestead outbound with its `hbw_` token. On attempt 1, it throws a simulated `503` gateway error:

   ```ts
   worker.afterUpdate("expenses", async (ctx) => {
     if (ctx.attempt === 1) {
       throw new Error("Simulated 503 payment gateway timeout");
     }

     // Pass ctx.invocation_id as the record ID so retries never double-create.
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

   Homestead retries with backoff and delivers the same `invocation_id`. Attempt 2 writes one payout record and sets `payout_status` to `"paid"`.

6. ### Inspect the unified activity trail

   [`activity.mjs`](../examples/expense-approval-agent/activity.mjs) combines Proposals, Operations, record revisions (`{path}/revisions`), and worker invocations into one output. You see:
   - What the agent requested and which policy rule triggered approval
   - Which human approved the change
   - Every revision of the expense record
   - Both delivery attempts of the payout worker
<!-- steps:end -->

---

## Run against a live server in four terminals

To step through each process manually and watch the Admin Console update live, run these commands in separate terminals:

```sh
# Terminal 1: start Homestead and note the printed Setup code
homestead serve

# Terminal 2: run idempotent API setup and note the printed tokens
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_SETUP_CODE=<printed-code> \
  node examples/expense-approval-agent/setup.mjs

# Terminal 3: start the Pull Worker
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_WORKER_TOKEN=hbw_... \
  node examples/expense-approval-agent/worker.mjs

# Terminal 4: run the agent script against the live server
HOMESTEAD_URL=http://localhost:8787 node examples/expense-approval-agent/demo.mjs
```

---

## Source files

- [`homestead.yaml`](../examples/expense-approval-agent/homestead.yaml) defines the Blueprint collections, CEL policies, `groups/finance`, worker, agent scopes, hooks, and seed data.
- [`setup.mjs`](../examples/expense-approval-agent/setup.mjs) configures the server through the REST API.
- [`worker.mjs`](../examples/expense-approval-agent/worker.mjs) handles `recheck_on_approval` and retry-safe `after_update` payouts.
- [`activity.mjs`](../examples/expense-approval-agent/activity.mjs) prints the combined audit trail.
- [`demo.mjs`](../examples/expense-approval-agent/demo.mjs) runs the full demo against a temporary or live server.
- [`demo.test.mjs`](../examples/expense-approval-agent/demo.test.mjs) runs the demo as an automated Node test (`node --test examples/expense-approval-agent/demo.test.mjs`).

## Next steps

<!-- cards:start -->
- [How Homestead works](how-it-works.md): Read the request pipeline and architectural tradeoffs.
- [Human-in-the-loop approvals](approvals.md): Add revision loops (`needs_revision`), Slack approvals, and custom `policy.approve` rules.
- [Pull Workers and webhooks](workers.md): Write durable workers in TypeScript, Python, Go, or Rust.
<!-- cards:end -->

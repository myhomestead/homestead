# Flagship Example: Expense Approval Agent

> *"A backend where agents can do useful work under rules you control, with human approval when needed."*

This runnable example proves Homestead's core agentic BaaS loop in under two minutes with zero manual Console configuration:

1. **Repeatable Setup (`setup.mjs`):** Idempotently bootstraps Homestead and configures the `expenses` and `payouts` collections, Permissions v2 CEL policies (field redaction + proposal gating), `groups/finance`, scoped agent `apps/expense-agent`, Pull Worker `workers/payout-worker`, and lifecycle hooks (`before_update` with `recheck_on_approval: true` and `after_update` transactional outbox trigger).
2. **Scoped Agent Reads over MCP:** The agent paginates `expenses` via MCP `list_records` (`page_token`) — `internal_audit_note` is automatically redacted by Permissions v2 (`!actor.is_agent`).
3. **Routine vs. Consequential Writes:**
   - Categorizing an \$18 coffee receipt succeeds immediately (`200 OK`).
   - Approving a \$1,850 laptop triggers `require_proposal`, returning HTTP `202 Accepted` with an AEP-151 **Operation** (`done: false`) and a pending **Proposal**.
   - Attempting to self-approve fails with `403 Forbidden`.
4. **Human Approval + `recheck_on_approval`:** A Finance Admin approves the proposal; Homestead re-runs `hooks/expense-approval-recheck` (`approval_recheck: true`), verifies the \$5,000 policy ceiling, and stamps `policy_check: "rechecked_on_approval"`.
5. **Durable Retry & Deduplication (`worker.mjs`):** `hooks/expense-payout` fires atomically via the transactional outbox. The Pull Worker simulates a transient `503` payment gateway failure on attempt 1, receives the automatic retry with the **exact same `invocation_id`**, deduplicates cleanly against the `payouts` ledger, and marks the expense `paid`.
6. **Activity Trail (`activity.mjs`):** Prints a unified audit report stitching Proposals, Operations, Record Revisions, and Worker Invocations so you can see who requested a change, who approved it, and whether downstream work succeeded.

## Run in 60 Seconds

```sh
# 1. Build the single-binary Homestead server
cargo build -p homestead-cli --bin homestead

# 2. Run the self-contained end-to-end demo (spawns a temporary Homestead server automatically)
node examples/expense-approval-agent/demo.mjs
```

Or run it as an automated regression test:

```sh
node --test examples/expense-approval-agent/demo.test.mjs
```

## Run Against Your Own Homestead Server

If you want to inspect the live data, proposals, and invocations in the embedded Data UI (`http://localhost:8787/`):

```sh
# Terminal 1: Start Homestead (note the printed one-time Setup code)
cargo run -p homestead-cli --bin homestead -- serve

# Terminal 2: Run repeatable setup (prints tokens)
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_SETUP_CODE=<printed-code> \
  node examples/expense-approval-agent/setup.mjs

# Terminal 3: Start the Pull Worker
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_WORKER_TOKEN=hbw_... \
  node examples/expense-approval-agent/worker.mjs

# Terminal 4: Or run the full scripted demo against the live server
HOMESTEAD_URL=http://localhost:8787 node examples/expense-approval-agent/demo.mjs
```

## Files

- [`setup.mjs`](setup.mjs) — Repeatable, idempotent project setup (schemas, CEL policies, group, agent, worker, hooks, seed data)
- [`worker.mjs`](worker.mjs) — Pull Worker implementing `before_update` (`recheck_on_approval`) and retry-safe, `invocation_id`-deduplicated `after_update` payouts
- [`activity.mjs`](activity.mjs) — Activity trail helper combining Proposals, Operations, Record Revisions, and Invocations
- [`demo.mjs`](demo.mjs) — End-to-end runnable demo script
- [`demo.test.mjs`](demo.test.mjs) — Automated Node regression test run in CI

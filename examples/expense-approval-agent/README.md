# Flagship Example: Expense Approval Agent

> *"A backend where agents can do useful work under rules you control, with human approval when needed."*

This runnable example proves Homestead's core agentic BaaS loop in under two minutes with zero manual Console configuration:

1. **Declarative Blueprint (`homestead.yaml`) & Repeatable Setup (`setup.mjs`):** Configures the `expenses` and `payouts` collections, Permissions v2 CEL policies (field redaction + proposal gating), `groups/finance`, scoped agent `apps/expense-agent`, Pull Worker `workers/payout-worker`, and lifecycle hooks (`before_update` with `recheck_on_approval: true` and `after_update` transactional outbox trigger).
2. **Scoped Agent Reads over MCP:** The agent paginates `expenses` via MCP `list_records` (`page_token`) — `internal_audit_note` is automatically redacted by Permissions v2 (`!actor.is_agent`).
3. **Routine vs. Consequential Writes:**
   - Categorizing an \$18 coffee receipt succeeds immediately (`200 OK`).
   - Approving a \$1,850 laptop triggers `require_proposal`, returning HTTP `202 Accepted` with an AEP-151 **Operation** (`done: false`) and a pending **Proposal**.
   - Attempting to self-approve fails with `403 Forbidden`.
4. **Human Approval + `recheck_on_approval`:** A Finance reviewer approves the proposal; Homestead re-runs `hooks/expense-approval-recheck` (`approval_recheck: true`), verifies the \$5,000 policy ceiling, and stamps `policy_check: "rechecked_on_approval"`.
5. **Durable Retry & Deduplication (`worker.mjs`):** `hooks/expense-payout` fires atomically via the transactional outbox. The Pull Worker simulates a transient `503` payment gateway failure on attempt 1, receives the automatic retry with the **exact same `invocation_id`**, deduplicates cleanly against the `payouts` ledger, and marks the expense `paid`.
6. **Activity Trail (`activity.mjs`):** Prints a unified audit report stitching Proposals, Operations, Record Revisions, and Worker Invocations so you can see who requested a change, who approved it, and whether downstream work succeeded.

## Run in 60 Seconds

With `homestead` installed (via Homebrew, `install.sh`, or `cargo build -p homestead-cli --bin homestead`), run the self-contained end-to-end demo (spawns a temporary Homestead server automatically):

```sh
node examples/expense-approval-agent/demo.mjs
```

Or run it as an automated regression test:

```sh
node --test examples/expense-approval-agent/demo.test.mjs
```

## Explore Interactively in the Admin Console

Boot the included `homestead.yaml` Blueprint directly in one command and inspect the collections, policies, and Review Inbox live at `http://localhost:8787/`:

```sh
homestead up examples/expense-approval-agent --open
```

Or run the scripted setup + Pull Worker against a live server:

```sh
# Terminal 1: Start Homestead (note the printed one-time Setup code)
homestead serve

# Terminal 2: Run repeatable setup (prints tokens)
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_SETUP_CODE=<printed-code> \
  node examples/expense-approval-agent/setup.mjs

# Terminal 3: Start the Pull Worker
HOMESTEAD_URL=http://localhost:8787 HOMESTEAD_WORKER_TOKEN=hbw_... \
  node examples/expense-approval-agent/worker.mjs

# Terminal 4: Run the scripted demo against the live server
HOMESTEAD_URL=http://localhost:8787 node examples/expense-approval-agent/demo.mjs
```

## Run the Pull Worker in Go

To use the standard library Go worker instead of `worker.mjs`, run the server and setup in terminals 1 and 2 above. Set `HOMESTEAD_WORKER_TOKEN` to `tokens.worker` from that setup in terminal 3. Use the same `HOMESTEAD_URL` as setup (default `http://127.0.0.1:8787`).

Run these commands from the repository root with Go 1.22 or later.

```sh
cd examples/expense-approval-agent/go-worker
go test ./...
go build .
./go-worker
```

In terminal 4, use `tokens.agent` from setup as `HOMESTEAD_AGENT_TOKEN` and request approval for the seeded laptop.

```sh
curl -i -X PATCH "${HOMESTEAD_URL:-http://127.0.0.1:8787}/v1/expenses/exp-laptop" \
  -H "Authorization: Bearer $HOMESTEAD_AGENT_TOKEN" \
  -H "Content-Type: application/merge-patch+json" \
  -d '{"status":"approved"}'
```

Expect HTTP 202. Approve the proposal in the Admin Console's Review Inbox. The worker stamps `policy_check` on recheck and rejects amounts over $5,000. The first payout attempt simulates a retryable 503 unless you set `SIMULATE_FAILURE=0`. The next attempt records a single payout and marks the expense paid.

The worker reserves each `invocation_id` as the payout record ID. If the expense update failed after the payout was saved, a retry sees HTTP 409 for that ID and finishes the update. Ctrl+C or SIGTERM stops new polls and lets the current delivery finish.

Run only one implementation for the example. Keep `demo.mjs` stopped while testing Go. It runs setup again, rotates the worker token and starts its own JavaScript worker.

## Files

- [`homestead.yaml`](homestead.yaml) — Declarative Blueprint manifest defining collections, CEL policies, `groups/finance`, worker, agent scopes, hooks, and seed data
- [`setup.mjs`](setup.mjs) — Repeatable, idempotent API setup script
- [`worker.mjs`](worker.mjs) — Pull Worker implementing `before_update` (`recheck_on_approval`) and retry-safe, `invocation_id`-deduplicated `after_update` payouts
- [`go-worker/`](go-worker/) — Standalone Go implementation of the two expense hooks, with no third-party dependencies
- [`activity.mjs`](activity.mjs) — Activity trail helper combining Proposals, Operations, Record Revisions, and Invocations
- [`demo.mjs`](demo.mjs) — End-to-end runnable demo script
- [`demo.test.mjs`](demo.test.mjs) — Automated Node regression test run in CI

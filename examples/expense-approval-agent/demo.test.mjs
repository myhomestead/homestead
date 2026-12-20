// Automated end-to-end regression test for the flagship Expense Approval Agent workflow.
//
// Runs against a real compiled `homestead` binary on an ephemeral port and verifies:
//   - Repeatable idempotent project setup (collections, CEL policies, groups, agent, worker, hooks)
//   - MCP pagination (`page_token`) and field-level redaction (`internal_audit_note` hidden from agents)
//   - Routine agent work succeeds directly while consequential work returns 202 Operation + Proposal
//   - Agents cannot self-approve proposals (403)
//   - Human approval executes `recheck_on_approval` hook live and mutates `policy_check`
//   - Pull Worker handles transient 503 failure, retries with the same `invocation_id`, and deduplicates payout
//   - Activity trail stitches proposer, approval decision, revisions, and worker invocation attempts
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { runDemo } from "./demo.mjs";

describe("Flagship Example: Expense Approval Agent (end-to-end)", () => {
  it("runs the full permission -> proposal -> approval -> recheck -> retry -> payout workflow", async () => {
    const res = await runDemo({ quiet: true });

    // 1. MCP pagination returned both seeded expenses with `internal_audit_note` redacted.
    assert.equal(res.mcpExpenses.length, 2);
    for (const exp of res.mcpExpenses) {
      assert.equal(
        Object.prototype.hasOwnProperty.call(exp, "internal_audit_note"),
        false,
        `expected internal_audit_note to be redacted over MCP: ${JSON.stringify(exp)}`,
      );
    }

    // 2. Routine update ($18 coffee categorization) succeeded immediately without a proposal.
    assert.equal(res.coffeeUpdated.path, "expenses/exp-coffee");
    assert.equal(res.coffeeUpdated.category, "meals_and_coffee");

    // 3. Consequential update ($1,850 laptop approval) was gated into a pending Operation + Proposal.
    assert.equal(res.stagedOp.done, false);
    assert.ok(res.proposalPath.startsWith("proposals/"));
    assert.equal(res.selfApproveStatus, 403);

    // 4. Human approval succeeded and ran the `recheck_on_approval` hook live.
    assert.equal(res.approved.proposal.status, "approved");
    assert.equal(res.approved.operation.done, true);
    assert.equal(res.paidExpense.status, "approved");
    assert.equal(res.paidExpense.policy_check, "rechecked_on_approval");
    assert.equal(res.paidExpense.payout_status, "paid");

    // 5. Pull Worker saw attempt 1 (503) and attempt 2 (succeeded) with the EXACT same `invocation_id`,
    //    and wrote exactly one deduplicated payout record.
    const afterDeliveries = res.workerEvents.filter((e) => e.type === "after_update_received");
    assert.equal(afterDeliveries.length, 2, `expected 2 delivery attempts: ${JSON.stringify(res.workerEvents)}`);
    assert.equal(afterDeliveries[0].attempt, 1);
    assert.equal(afterDeliveries[1].attempt, 2);
    assert.equal(
      afterDeliveries[0].invocation_id,
      afterDeliveries[1].invocation_id,
      "retry must carry identical invocation_id for deduplication",
    );

    assert.equal(res.payouts.length, 1);
    assert.equal(res.payouts[0].invocation_id, afterDeliveries[0].invocation_id);
    assert.equal(res.payouts[0].expense, "expenses/exp-laptop");
    assert.equal(res.payouts[0].amount, 1850);
    assert.equal(res.payouts[0].attempts_seen, 2);

    // 6. Activity trail stitches proposals, revisions, and downstream invocations cleanly.
    assert.equal(res.trail.record_path, "expenses/exp-laptop");
    assert.equal(res.trail.proposals.length, 1);
    assert.equal(res.trail.proposals[0].proposer, "apps/expense-agent");
    assert.equal(res.trail.proposals[0].status, "approved");
    assert.ok(res.trail.proposals[0].decided_by.startsWith("superusers/"));
    assert.ok(res.trail.proposals[0].decide_time, "expected decide_time");
    assert.ok(res.trail.revisions.length >= 3, "expected create + approve + paid revisions");
    assert.ok(res.trail.revisions[0].revision_id, "expected revision_id");

    const payoutInv = res.trail.invocations.find((i) => i.target === "hooks/expense-payout");
    assert.ok(payoutInv, `expected expense-payout invocation in trail: ${JSON.stringify(res.trail.invocations)}`);
    assert.equal(payoutInv.status, "succeeded");
    assert.equal(payoutInv.attempt, 2);
  });
});

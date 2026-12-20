// Activity Trail builder for Homestead.
//
// Stitches existing Proposals, AEP-151 Operations, Record Revisions, and Hook/Action
// Invocations into a single readable audit trail answering:
//   1. Who requested a change and what was proposed
//   2. Who approved (or rejected) it and why
//   3. What record revisions were committed
//   4. Whether downstream workers succeeded (and how many attempts it took)

/**
 * Fetches and correlates the full activity trail for a single record.
 */
export async function buildActivityTrail(adminClient, { collection, recordId }) {
  const recordPath = `${collection}/${recordId}`;

  const [record, revisionsRes, allProposals, allInvocations] = await Promise.all([
    adminClient.get(recordPath),
    adminClient.revisions(recordPath),
    adminClient.proposals.list({ max_page_size: 100 }),
    adminClient.invocations.list({ collection, limit: 100 }),
  ]);

  const proposals = [];
  for (const p of allProposals) {
    const detail = await adminClient.proposals.get(p.path || p.id);
    const touchesRecord = (detail.changes || []).some((ch) => {
      if (ch.path === recordPath) return true;
      if (ch.collection === collection && ch.id === recordId) return true;
      return false;
    });
    if (!touchesRecord) continue;
    let operation = null;
    if (detail.operation) {
      operation = await adminClient.operations.get(detail.operation).catch(() => null);
    }
    proposals.push({
      path: detail.path,
      title: detail.title,
      status: detail.status,
      proposer: detail.proposed_by,
      create_time: detail.create_time,
      decided_by: detail.decided_by,
      decision_note: detail.decision_note,
      decide_time: detail.decided_by ? detail.update_time : null,
      edited_by_approver: detail.edited_by_approver,
      changes: detail.changes,
      operation: operation
        ? {
            path: operation.path,
            done: operation.done,
            error: operation.error || null,
          }
        : null,
    });
  }

  const invocations = allInvocations
    .filter((inv) => inv.record_id === recordId)
    .map((inv) => ({
      id: inv.id,
      path: inv.path,
      kind: inv.kind,
      target: `${inv.target_kind}s/${inv.target_id}`,
      worker_id: inv.worker_id,
      status: inv.status,
      attempt: inv.attempt,
      max_attempts: inv.max_attempts,
      actor_path: inv.actor_path,
      duration_ms: inv.duration_ms,
      result: inv.result || null,
      error: inv.error || null,
      create_time: inv.create_time,
      complete_time: inv.complete_time,
    }))
    .reverse();

  const revisions = (revisionsRes?.results || [])
    .map((r) => ({
      revision_id: r.revision_id,
      op: r.op,
      actor: r.actor,
      time: r.create_time,
      status: r.snapshot?.status,
      payout_status: r.snapshot?.payout_status,
      policy_check: r.snapshot?.policy_check,
    }))
    .reverse();

  return {
    record_path: recordPath,
    current_state: {
      merchant: record.merchant,
      amount: record.amount,
      status: record.status,
      payout_status: record.payout_status,
      policy_check: record.policy_check,
    },
    proposals,
    revisions,
    invocations,
  };
}

/**
 * Formats an activity trail into a concise human-readable terminal report.
 */
export function formatActivityTrail(trail) {
  const lines = [];
  lines.push(`=== Activity Trail for ${trail.record_path} ===`);
  lines.push(
    `Current state: merchant="${trail.current_state.merchant}" amount=$${trail.current_state.amount} ` +
      `status=${trail.current_state.status} payout_status=${trail.current_state.payout_status} ` +
      `policy_check=${trail.current_state.policy_check || "none"}`,
  );

  lines.push("");
  lines.push("1. Proposals & Human Approvals:");
  if (trail.proposals.length === 0) {
    lines.push("   (none)");
  } else {
    for (const p of trail.proposals) {
      lines.push(`   - ${p.path} [${p.status}] "${p.title}"`);
      lines.push(`     Requested by : ${p.proposer} at ${p.create_time}`);
      lines.push(`     Decided by   : ${p.decided_by || "pending"} (${p.decision_note || "no note"}) at ${p.decide_time || "-"}`);
      lines.push(`     Operation    : ${p.operation ? `${p.operation.path} (done=${p.operation.done})` : "n/a"}`);
      lines.push(`     Changes      : ${JSON.stringify(p.changes)}`);
    }
  }

  lines.push("");
  lines.push("2. Record Revisions (chronological):");
  for (const r of trail.revisions) {
    lines.push(
      `   - ${r.revision_id} (${r.op}) by ${r.actor || "system"} at ${r.time} -> status=${r.status}, payout_status=${r.payout_status}, policy_check=${r.policy_check || "-"}`,
    );
  }

  lines.push("");
  lines.push("3. Downstream Worker Invocations:");
  if (trail.invocations.length === 0) {
    lines.push("   (none)");
  } else {
    for (const inv of trail.invocations) {
      const dur = inv.duration_ms != null ? ` duration=${inv.duration_ms}ms` : "";
      lines.push(
        `   - ${inv.path} (${inv.kind} -> ${inv.target}) status=${inv.status} attempts=${inv.attempt}/${inv.max_attempts}${dur}`,
      );
      if (inv.result) {
        lines.push(`     Result: ${JSON.stringify(inv.result)}`);
      }
      if (inv.error) {
        lines.push(`     Last error: ${JSON.stringify(inv.error)}`);
      }
    }
  }

  return lines.join("\n");
}

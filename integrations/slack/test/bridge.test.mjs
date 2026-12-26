import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import { buildProposalMessage, buildRejectReasonModal, summarizeChange } from "../src/blocks.mjs";
import { ProposalSlackBridge } from "../src/bot.mjs";
import { HomesteadProposalsClient } from "../src/homestead.mjs";

function makeFakeSlack() {
  const posted = [];
  const updated = [];
  const ephemeral = [];
  let seq = 1;

  return {
    posted,
    updated,
    ephemeral,
    client: {
      chat: {
        async postMessage(args) {
          const ts = `1700000000.00000${seq++}`;
          posted.push({ ...args, ts });
          return { ok: true, channel: args.channel, ts };
        },
        async update(args) {
          updated.push(args);
          return { ok: true, channel: args.channel, ts: args.ts };
        },
        async postEphemeral(args) {
          ephemeral.push(args);
          return { ok: true };
        },
      },
    },
  };
}

test("buildProposalMessage renders pending diffs, buttons, and resolved states cleanly", () => {
  const pending = {
    id: "pr_laptop",
    path: "proposals/pr_laptop",
    status: "pending",
    title: "Approve laptop expense",
    reason: "Onboarding workstation",
    policy_reason: "actor.is_agent && next.amount > 100",
    proposed_by: "apps/expense-agent",
    target_owner: "household",
    changes: [
      {
        op: "record_update",
        path: "expenses/exp-laptop",
        patch: { status: "approved", amount: 1850 },
      },
    ],
  };

  const pendingMsg = buildProposalMessage(pending, {
    consoleUrl: "http://localhost:8787",
    currentSnapshots: {
      "expenses/exp-laptop": { status: "pending", amount: 1850 },
    },
  });

  assert.match(pendingMsg.text, /Pending review/);
  const actionsBlock = pendingMsg.blocks.find((b) => b.type === "actions");
  assert.ok(actionsBlock, "pending card should include action buttons");
  assert.equal(actionsBlock.elements[0].action_id, "homestead_proposal_approve");
  assert.equal(actionsBlock.elements[1].action_id, "homestead_proposal_reject");
  assert.equal(actionsBlock.elements[2].action_id, "homestead_proposal_reject_modal");
  assert.equal(actionsBlock.elements[3].url, "http://localhost:8787/#/inbox");

  const diffSummary = summarizeChange(pending.changes[0], {
    "expenses/exp-laptop": { status: "pending", amount: 1850 },
  });
  assert.match(diffSummary, /"pending" → "approved"/);

  const approvedMsg = buildProposalMessage(
    {
      ...pending,
      status: "approved",
      decided_by: "apps/slack-bot",
      decision_note: "Approved in Slack by @alex (U123)",
    },
    { consoleUrl: "http://localhost:8787" },
  );
  assert.equal(
    approvedMsg.blocks.some((b) => b.type === "actions"),
    false,
    "resolved card must remove action buttons",
  );
  const ctx = approvedMsg.blocks.find((b) => b.type === "context");
  assert.match(ctx.elements[0].text, /Approved/);
  assert.match(ctx.elements[0].text, /@alex/);

  const modal = buildRejectReasonModal({
    proposalId: "pr_laptop",
    channelId: "C123",
    messageTs: "1700.1",
  });
  assert.equal(modal.callback_id, "homestead_reject_reason_view");
  assert.equal(JSON.parse(modal.private_metadata).proposalId, "pr_laptop");
});

test("ProposalSlackBridge enforces allowlist and syncs SSE + interactive Approve/Reject end-to-end", async () => {
  const proposals = new Map();
  const sseClients = new Set();
  let seq = 1;

  const broadcastProposal = (prop) => {
    const cursor = String(seq++);
    const frame =
      `id: ${cursor}\n` +
      `event: upsert\n` +
      `data: ${JSON.stringify({
        op: "upsert",
        path: prop.path,
        collection: "proposals",
        id: prop.id,
        cursor,
        record: prop,
      })}\n\n`;
    for (const res of sseClients) {
      res.write(frame);
    }
  };

  let sseReadyResolve;
  const sseReady = new Promise((r) => {
    sseReadyResolve = r;
  });

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url, "http://127.0.0.1");
    assert.equal(req.headers.authorization, "Bearer hsa_test_bridge");

    if (req.method === "GET" && url.pathname === "/v1/changes:stream") {
      assert.equal(url.searchParams.get("collections"), "proposals");
      res.writeHead(200, {
        "content-type": "text/event-stream",
        "cache-control": "no-cache",
      });
      res.write(`id: 0\nevent: ready\ndata: {"cursor":"0"}\n\n`);
      sseClients.add(res);
      sseReadyResolve();
      req.on("close", () => sseClients.delete(res));
      return;
    }

    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString("utf8")) : {};

    const getMatch = url.pathname.match(/^\/v1\/proposals\/([^/:]+)$/);
    if (req.method === "GET" && getMatch) {
      const prop = proposals.get(getMatch[1]);
      if (!prop) {
        res.writeHead(404).end(JSON.stringify({ title: "Not found" }));
        return;
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          ...prop,
          current_snapshots: { "orders/ord-1": { status: "draft" } },
        }),
      );
      return;
    }

    const approveMatch = url.pathname.match(/^\/v1\/proposals\/([^/:]+):approve$/);
    if (req.method === "POST" && approveMatch) {
      const prop = proposals.get(approveMatch[1]);
      const updated = {
        ...prop,
        status: "approved",
        decided_by: "apps/slack-bot",
        decision_note: body.note || null,
      };
      proposals.set(updated.id, updated);
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ proposal: updated, operation: { done: true } }));
      broadcastProposal(updated);
      return;
    }

    const rejectMatch = url.pathname.match(/^\/v1\/proposals\/([^/:]+):reject$/);
    if (req.method === "POST" && rejectMatch) {
      const prop = proposals.get(rejectMatch[1]);
      const updated = {
        ...prop,
        status: "rejected",
        decided_by: "apps/slack-bot",
        decision_note: body.reason || "Rejected",
      };
      proposals.set(updated.id, updated);
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ proposal: updated, operation: { done: true } }));
      broadcastProposal(updated);
      return;
    }

    res.writeHead(404).end();
  });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address();
  const baseUrl = `http://127.0.0.1:${port}`;

  const slack = makeFakeSlack();
  const homestead = new HomesteadProposalsClient({
    baseUrl,
    token: "hsa_test_bridge",
  });
  const bridge = new ProposalSlackBridge({
    homestead,
    slackClient: slack.client,
    channelId: "C_APPROVALS",
    consoleUrl: baseUrl,
    allowedApprovers: ["U_ALICE"],
    reconnectDelayMs: 50,
    logger: { info() {}, warn() {}, error() {} },
  });

  const ac = new AbortController();
  const loopPromise = bridge.runStreamLoop({ signal: ac.signal });

  try {
    await sseReady;

    // 1. New pending proposal arrives via SSE -> Slack bot posts Block Kit card.
    const p1 = {
      id: "pr_1",
      path: "proposals/pr_1",
      status: "pending",
      title: "Create standing desk order",
      reason: "Team equipment",
      policy_reason: "actor.is_agent",
      proposed_by: "apps/buyer-agent",
      target_owner: "household",
      changes: [{ op: "record_create", collection: "orders", body: { item: "Desk" } }],
    };
    proposals.set(p1.id, p1);
    broadcastProposal(p1);

    await waitFor(() => slack.posted.length === 1);
    assert.equal(slack.posted[0].channel, "C_APPROVALS");
    assert.match(slack.posted[0].text, /Create standing desk order/);

    // 2. Unauthorized Slack user clicks Approve -> blocked with ephemeral notice.
    const denied = await bridge.handleApproveAction({
      proposalId: "pr_1",
      slackUser: { id: "U_BOB", username: "bob" },
      channelId: "C_APPROVALS",
      messageTs: slack.posted[0].ts,
    });
    assert.equal(denied.ok, false);
    assert.equal(denied.reason, "unauthorized");
    assert.equal(slack.ephemeral.length, 1);
    assert.equal(proposals.get("pr_1").status, "pending");

    // 3. Authorized Slack user clicks Approve -> calls :approve with attribution & updates card.
    const approved = await bridge.handleApproveAction({
      proposalId: "pr_1",
      slackUser: { id: "U_ALICE", username: "alice" },
      channelId: "C_APPROVALS",
      messageTs: slack.posted[0].ts,
    });
    assert.equal(approved.ok, true);
    assert.equal(proposals.get("pr_1").status, "approved");
    assert.equal(
      proposals.get("pr_1").decision_note,
      "Approved in Slack by @alice (U_ALICE)",
    );
    await waitFor(() => slack.updated.length >= 1);
    const lastUpdate = slack.updated.at(-1);
    assert.equal(lastUpdate.ts, slack.posted[0].ts);
    assert.equal(
      lastUpdate.blocks.some((b) => b.type === "actions"),
      false,
    );

    // 4. Second proposal resolved externally (e.g. Console UI or Mac App) -> SSE updates Slack card!
    const p2 = {
      id: "pr_2",
      path: "proposals/pr_2",
      status: "pending",
      title: "Delete old draft",
      reason: "Cleanup",
      policy_reason: "actor.is_agent",
      proposed_by: "apps/cleaner",
      target_owner: "household",
      changes: [{ op: "record_delete", path: "notes/n1" }],
    };
    proposals.set(p2.id, p2);
    broadcastProposal(p2);
    await waitFor(() => slack.posted.length === 2);

    const p2External = {
      ...p2,
      status: "rejected",
      decided_by: "superusers/alex",
      decision_note: "Rejected from Homestead Mac App",
    };
    proposals.set(p2.id, p2External);
    const updatesBefore = slack.updated.length;
    broadcastProposal(p2External);
    await waitFor(() => slack.updated.length > updatesBefore);
    const synced = slack.updated.at(-1);
    assert.equal(synced.ts, slack.posted[1].ts);
    assert.match(synced.text, /Rejected/);
  } finally {
    ac.abort();
    for (const res of sseClients) res.end();
    await loopPromise;
    await new Promise((resolve) => server.close(resolve));
  }
});

async function waitFor(predicate, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Timed out after ${timeoutMs}ms`);
}

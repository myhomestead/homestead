// Flagship Homestead End-to-End Demo:
//   "A backend where agents can do useful work under rules you control,
//    with human approval when needed."
//
// Runs either against an existing HOMESTEAD_URL or spawns a fresh local `homestead serve`
// automatically on an ephemeral port (cleaning up on exit).
//
// Usage:
//   cargo build -p homestead-cli --bin homestead
//   node examples/expense-approval-agent/demo.mjs
import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { createClient, HomesteadError } from "../../sdk/js/homestead.js";
import { buildActivityTrail, formatActivityTrail } from "./activity.mjs";
import { setupProject } from "./setup.mjs";
import { createExpenseWorker } from "./worker.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "../..");

function getFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const { port } = srv.address();
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

function findHomesteadBinary() {
  const candidates = [
    process.env.HOMESTEAD_BIN,
    path.join(REPO_ROOT, "target/debug/homestead"),
    path.join(REPO_ROOT, "target/release/homestead"),
  ].filter(Boolean);
  for (const bin of candidates) {
    if (fs.existsSync(bin)) return bin;
  }
  return "homestead";
}

async function waitForReady(url, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`${url}/v1/capabilities`);
      if (r.ok) return;
    } catch {
      // Server still starting.
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`Timed out waiting for Homestead server at ${url}`);
}

async function startTempServer() {
  const port = await getFreePort();
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), "homestead-expense-demo-"));
  const url = `http://localhost:${port}`;
  const bin = findHomesteadBinary();
  const logs = [];
  let setupCode = null;

  const child = spawn(bin, ["serve", "--dir", dataDir, "--listen", `127.0.0.1:${port}`, "--origin", url], {
    stdio: ["ignore", "pipe", "pipe"],
  });
  const onChunk = (d) => {
    const s = d.toString("utf8");
    logs.push(s);
    const m = s.match(/Setup code:\s*(\S+)/);
    if (m) setupCode = m[1];
  };
  child.stdout.on("data", onChunk);
  child.stderr.on("data", onChunk);

  try {
    await waitForReady(url);
  } catch (err) {
    child.kill("SIGTERM");
    throw new Error(`${err.message}\nServer logs:\n${logs.join("")}`);
  }

  return {
    url,
    setupCode,
    stop: async () => {
      child.kill("SIGTERM");
      await new Promise((resolve) => {
        const t = setTimeout(() => {
          child.kill("SIGKILL");
          resolve();
        }, 3000);
        child.once("exit", () => {
          clearTimeout(t);
          resolve();
        });
      });
      fs.rmSync(dataDir, { recursive: true, force: true });
    },
  };
}

async function mcpToolCall(url, token, name, args) {
  const res = await fetch(`${url.replace(/\/$/, "")}/mcp`, {
    method: "POST",
    headers: {
      "content-type": "application/json",
      authorization: `Bearer ${token}`,
    },
    body: JSON.stringify({
      jsonrpc: "2.0",
      id: 1,
      method: "tools/call",
      params: { name, arguments: args },
    }),
  });
  const body = await res.json();
  if (!res.ok || body.error) {
    throw new Error(`MCP call ${name} failed: ${JSON.stringify(body)}`);
  }
  const text = body.result?.content?.[0]?.text || "";
  return {
    isError: Boolean(body.result?.isError),
    data: text ? JSON.parse(text) : null,
  };
}

async function waitForCondition(fn, timeoutMs = 12_000, intervalMs = 150) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const val = await fn();
    if (val) return val;
    await new Promise((r) => setTimeout(r, intervalMs));
  }
  throw new Error(`Timed out after ${timeoutMs}ms waiting for condition`);
}

/**
 * Executes the complete permission -> proposal -> approval -> recheck -> retry -> payout workflow.
 */
export async function runDemo({ url: externalUrl = process.env.HOMESTEAD_URL, quiet = false } = {}) {
  const log = quiet ? () => {} : (msg) => console.log(msg);
  let server = null;
  const url = externalUrl || (server = await startTempServer()).url;

  let workerRunner = null;
  let workerLoop = null;

  try {
    log(`\n[1/6] Running repeatable project setup against ${url}...`);
    const setupCode = server?.setupCode || process.env.HOMESTEAD_SETUP_CODE || undefined;
    const setup1 = await setupProject({ url, setupCode });
    // Prove setup is repeatable / idempotent (re-running updates in place without duplicating records).
    const setup = await setupProject({ url, setupCode });
    log(`      Setup complete (bootstrapped=${setup1.bootstrapped}, idempotent re-run ok).`);

    const admin = createClient({ url, token: setup.adminToken, offline: false });
    const agent = createClient({ url, token: setup.agentToken, offline: false });

    log("\n[2/6] Starting Pull Worker (payout-worker) with simulated transient 503 on first payout...");
    const { runner, events: workerEvents } = createExpenseWorker({
      url,
      workerToken: setup.workerToken,
      simulateTransientFailure: true,
      waitMs: 300,
      onLog: (line) => log(`      ${line}`),
    });
    workerRunner = runner;
    workerLoop = runner.start();

    log("\n[3/6] Agent reads expenses over MCP (verifying pagination & field redaction)...");
    const mcpPages = [];
    let pageToken = undefined;
    for (;;) {
      const args = { collection: "expenses", max_page_size: 1 };
      if (pageToken) args.page_token = pageToken;
      const page = await mcpToolCall(url, setup.agentToken, "list_records", args);
      if (page.isError) throw new Error(`MCP list_records failed: ${JSON.stringify(page.data)}`);
      mcpPages.push(...page.data.results);
      if (page.data.next_page_token) {
        pageToken = page.data.next_page_token;
      } else {
        break;
      }
    }
    const laptopViaMcp = mcpPages.find((r) => r.id === "exp-laptop");
    log(
      `      MCP returned ${mcpPages.length} expenses across pages; internal_audit_note redacted=${!("internal_audit_note" in laptopViaMcp)}`,
    );

    log("\n[4/6] Agent performs routine triage directly, then proposes a $1,850 approval...");
    // Routine categorization of a small $18 expense succeeds immediately (no human friction).
    const coffeeUpdated = await agent.collection("expenses").update("exp-coffee", {
      category: "meals_and_coffee",
    });
    log(`      Routine update succeeded directly: ${coffeeUpdated.path} -> category="${coffeeUpdated.category}"`);

    // Approving the $1,850 laptop triggers `require_proposal` -> HTTP 202 AEP-151 Operation!
    const stagedOp = await agent.collection("expenses").update("exp-laptop", {
      status: "approved",
    });
    if (!agent.isOperation(stagedOp) || stagedOp.done !== false) {
      throw new Error(`Expected pending AEP-151 Operation, got: ${JSON.stringify(stagedOp)}`);
    }
    const proposalPath = stagedOp.metadata?.proposal;
    log(`      Consequential update gated! Returned ${stagedOp.path} (done=false) -> ${proposalPath}`);

    // Confirm the agent cannot self-approve its own proposal (403 Forbidden).
    let selfApproveStatus = null;
    try {
      await agent.proposals.approve(proposalPath);
    } catch (err) {
      if (err instanceof HomesteadError) selfApproveStatus = err.status;
      else throw err;
    }
    log(`      Agent self-approval blocked with HTTP ${selfApproveStatus}.`);

    log("\n[5/6] Human Finance Admin reviews & approves the proposal (triggering recheck_on_approval)...");
    const approved = await admin.proposals.approve(proposalPath, {
      note: "Verified against Q4 hardware budget #42",
    });
    log(
      `      Approved ${approved.proposal.path} by ${approved.proposal.decided_by}; ` +
        `operation ${approved.operation.path} done=${approved.operation.done}`,
    );

    const laptopAfterApprove = await admin.get("expenses/exp-laptop");
    log(
      `      expenses/exp-laptop status="${laptopAfterApprove.status}", ` +
        `policy_check="${laptopAfterApprove.policy_check}"`,
    );

    log("\n[6/6] Waiting for Pull Worker transient failure -> automatic retry -> idempotent payout...");
    const paidExpense = await waitForCondition(async () => {
      const rec = await admin.get("expenses/exp-laptop");
      return rec.payout_status === "paid" ? rec : null;
    }, 12_000);

    const payouts = await admin.collection("payouts").list();
    const trail = await buildActivityTrail(admin, {
      collection: "expenses",
      recordId: "exp-laptop",
    });

    log("");
    log(formatActivityTrail(trail));
    log("");

    return {
      mcpExpenses: mcpPages,
      coffeeUpdated,
      stagedOp,
      proposalPath,
      selfApproveStatus,
      approved,
      paidExpense,
      payouts: payouts.results,
      workerEvents,
      trail,
    };
  } finally {
    if (workerRunner) {
      workerRunner.stop();
      await workerLoop?.catch(() => {});
    }
    if (server) {
      await server.stop();
    }
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  runDemo().catch((err) => {
    console.error(err);
    process.exit(1);
  });
}

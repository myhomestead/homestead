import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { App } from "@slack/bolt";
import { buildProposalMessage, buildRejectReasonModal } from "./blocks.mjs";
import { ProposalSlackBridge } from "./bot.mjs";
import { HomesteadProposalsClient } from "./homestead.mjs";

function loadDotEnvIfPresent() {
  const pkgRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const candidates = [path.join(process.cwd(), ".env"), path.join(pkgRoot, ".env")];
  for (const file of candidates) {
    if (!fs.existsSync(file)) continue;
    const raw = fs.readFileSync(file, "utf8");
    for (const rawLine of raw.split(/\r?\n/)) {
      const line = rawLine.trim();
      if (!line || line.startsWith("#")) continue;
      const eq = line.indexOf("=");
      if (eq <= 0) continue;
      const key = line.slice(0, eq).trim();
      let val = line.slice(eq + 1).trim();
      if (
        (val.startsWith('"') && val.endsWith('"')) ||
        (val.startsWith("'") && val.endsWith("'"))
      ) {
        val = val.slice(1, -1);
      }
      if (key && process.env[key] === undefined) {
        process.env[key] = val;
      }
    }
    break;
  }
}

loadDotEnvIfPresent();

function requireEnv(name) {
  const val = process.env[name]?.trim();
  if (!val) {
    console.error(`Missing required environment variable: ${name}`);
    process.exit(1);
  }
  return val;
}

const homesteadUrl = requireEnv("HOMESTEAD_URL");
const homesteadToken = requireEnv("HOMESTEAD_TOKEN");
const slackBotToken = requireEnv("SLACK_BOT_TOKEN");
const slackAppToken = requireEnv("SLACK_APP_TOKEN");
const slackChannelId = requireEnv("SLACK_CHANNEL_ID");
const consoleUrl = (process.env.HOMESTEAD_CONSOLE_URL || homesteadUrl).trim();
const allowedApprovers = (process.env.SLACK_ALLOWED_APPROVERS || "")
  .split(",")
  .map((s) => s.trim())
  .filter(Boolean);
const postExistingPending =
  (process.env.POST_EXISTING_PENDING || "false").trim().toLowerCase() === "true";

const homestead = new HomesteadProposalsClient({
  baseUrl: homesteadUrl,
  token: homesteadToken,
});

const app = new App({
  token: slackBotToken,
  appToken: slackAppToken,
  socketMode: true,
});

const bridge = new ProposalSlackBridge({
  homestead,
  slackClient: app.client,
  channelId: slackChannelId,
  consoleUrl,
  allowedApprovers,
  postExistingPending,
});

app.action("homestead_proposal_approve", async ({ ack, body, action }) => {
  await ack();
  await bridge.handleApproveAction({
    proposalId: action.value,
    slackUser: body.user,
    channelId: body.channel?.id || slackChannelId,
    messageTs: body.message?.ts,
  });
});

app.action("homestead_proposal_reject", async ({ ack, body, action }) => {
  await ack();
  await bridge.handleRejectAction({
    proposalId: action.value,
    slackUser: body.user,
    channelId: body.channel?.id || slackChannelId,
    messageTs: body.message?.ts,
  });
});

app.action("homestead_proposal_reject_modal", async ({ ack, body, action, client }) => {
  await ack();
  if (!bridge.isAuthorizedApprover(body.user?.id)) {
    await bridge.postEphemeral(
      body.channel?.id || slackChannelId,
      body.user?.id,
      "You are not in `SLACK_ALLOWED_APPROVERS` for this Homestead instance.",
    );
    return;
  }
  await client.views.open({
    trigger_id: body.trigger_id,
    view: buildRejectReasonModal({
      proposalId: action.value,
      channelId: body.channel?.id || slackChannelId,
      messageTs: body.message?.ts,
    }),
  });
});

app.action("homestead_open_console", async ({ ack }) => {
  await ack();
});

app.view("homestead_reject_reason_view", async ({ ack, body, view }) => {
  await ack();
  let meta = {};
  try {
    meta = JSON.parse(view.private_metadata || "{}");
  } catch {
    meta = {};
  }
  const reason = view.state?.values?.reason_block?.reason_input?.value || "";
  await bridge.handleRejectAction({
    proposalId: meta.proposalId,
    slackUser: body.user,
    reason,
    channelId: meta.channelId || slackChannelId,
    messageTs: meta.messageTs,
  });
});

app.command("/homestead-proposals", async ({ ack, respond }) => {
  await ack();
  try {
    const pending = await homestead.listProposals({ status: "pending", maxPageSize: 10 });
    if (pending.length === 0) {
      await respond({
        response_type: "ephemeral",
        text: "No pending Homestead proposals right now.",
      });
      return;
    }
    const blocks = [];
    for (const p of pending.slice(0, 5)) {
      const card = buildProposalMessage(p, { consoleUrl });
      blocks.push(...card.blocks, { type: "divider" });
    }
    await respond({
      response_type: "ephemeral",
      text: `${pending.length} pending Homestead proposal(s)`,
      blocks: blocks.slice(0, 48),
    });
  } catch (err) {
    await respond({
      response_type: "ephemeral",
      text: `Could not load proposals: ${err.message}`,
    });
  }
});

const abortController = new AbortController();

async function main() {
  await app.start();
  console.log(
    `[homestead-slack] Socket Mode bot running -> channel=${slackChannelId} homestead=${homesteadUrl}`,
  );
  await bridge.runStreamLoop({ signal: abortController.signal });
}

for (const sig of ["SIGINT", "SIGTERM"]) {
  process.on(sig, async () => {
    console.log(`[homestead-slack] received ${sig}, shutting down…`);
    abortController.abort();
    await app.stop().catch(() => {});
    process.exit(0);
  });
}

main().catch((err) => {
  console.error("[homestead-slack] fatal error:", err);
  process.exit(1);
});

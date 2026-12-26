/**
 * Slack Block Kit builders for Homestead proposals and interactive decision modals.
 */

const STATUS_DISPLAY = {
  pending: { emoji: ":hourglass_flowing_sand:", label: "Pending review" },
  approved: { emoji: ":white_check_mark:", label: "Approved" },
  rejected: { emoji: ":no_entry_sign:", label: "Rejected" },
  cancelled: { emoji: ":x:", label: "Cancelled" },
  expired: { emoji: ":alarm_clock:", label: "Expired" },
};

function truncate(text, maxLen) {
  const s = String(text ?? "");
  if (s.length <= maxLen) return s;
  return `${s.slice(0, Math.max(1, maxLen - 1))}…`;
}

function escapeMrkdwn(text) {
  return String(text ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;");
}

function formatJsonValue(val) {
  if (val === undefined) return "unset";
  if (val === null) return "null";
  if (typeof val === "string") return JSON.stringify(truncate(val, 80));
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return truncate(JSON.stringify(val), 100);
}

/**
 * Formats one ProposalChange entry into a compact Slack mrkdwn bullet.
 */
export function summarizeChange(change, currentSnapshots = {}) {
  if (!change || typeof change !== "object") return "• Unknown change";
  switch (change.op) {
    case "record_create": {
      const target = change.parent
        ? `${change.parent}/${change.collection}`
        : change.collection;
      const idPart = change.id ? ` (${change.id})` : "";
      const fields = Object.entries(change.body || {})
        .slice(0, 6)
        .map(([k, v]) => `${k}=${formatJsonValue(v)}`)
        .join(", ");
      return `• *Create* \`${escapeMrkdwn(target)}${escapeMrkdwn(idPart)}\`${fields ? `\n    ${escapeMrkdwn(fields)}` : ""}`;
    }
    case "record_update": {
      const current = currentSnapshots?.[change.path] || {};
      const entries = Object.entries(change.patch || {}).slice(0, 6);
      const diffs = entries.map(([k, nextVal]) => {
        if (Object.prototype.hasOwnProperty.call(current, k)) {
          return `${k}: ${formatJsonValue(current[k])} → ${formatJsonValue(nextVal)}`;
        }
        return `${k}: ${formatJsonValue(nextVal)}`;
      });
      return `• *Update* \`${escapeMrkdwn(change.path)}\`${diffs.length ? `\n    ${escapeMrkdwn(diffs.join(" · "))}` : ""}`;
    }
    case "record_delete":
      return `• *Delete* \`${escapeMrkdwn(change.path)}\``;
    case "record_undelete":
      return `• *Restore* \`${escapeMrkdwn(change.path)}\``;
    case "link_create":
      return `• *Link* \`${escapeMrkdwn(change.from_path)}\` —_${escapeMrkdwn(change.relation)}_→ \`${escapeMrkdwn(change.to_path)}\``;
    case "link_delete":
      return `• *Unlink* \`${escapeMrkdwn(change.from_path)}\` —_${escapeMrkdwn(change.relation)}_→ \`${escapeMrkdwn(change.to_path)}\``;
    case "schema_create":
      return `• *Create collection* \`${escapeMrkdwn(change.spec?.name || "?")}\``;
    case "schema_update":
      return `• *Update collection* \`${escapeMrkdwn(change.name)}\``;
    case "schema_delete":
      return `• *Delete collection* \`${escapeMrkdwn(change.name)}\``;
    case "blob_delete":
      return `• *Delete blob* \`${escapeMrkdwn(change.path)}\``;
    case "action_invoke": {
      const target = change.collection
        ? change.record_id
          ? `${change.collection}/${change.record_id}`
          : change.collection
        : "global";
      return `• *Run action* \`${escapeMrkdwn(change.action_id)}\` on \`${escapeMrkdwn(target)}\``;
    }
    default:
      return `• \`${escapeMrkdwn(change.op)}\``;
  }
}

/**
 * Builds the Slack Block Kit message (`text` fallback + `blocks`) for a Homestead proposal.
 */
export function buildProposalMessage(proposal, { consoleUrl = "", currentSnapshots = {} } = {}) {
  const statusInfo = STATUS_DISPLAY[proposal.status] || {
    emoji: ":bell:",
    label: proposal.status || "unknown",
  };
  const title = proposal.title?.trim() || proposal.path || `Proposal ${proposal.id}`;
  const headerText = truncate(`${statusInfo.emoji} ${title}`, 150);
  const inboxUrl = consoleUrl ? `${consoleUrl.replace(/\/+$/, "")}/#/inbox` : "";

  const blocks = [
    {
      type: "header",
      text: {
        type: "plain_text",
        text: headerText,
        emoji: true,
      },
    },
    {
      type: "section",
      fields: [
        {
          type: "mrkdwn",
          text: `*Status*\n${statusInfo.emoji} ${statusInfo.label}`,
        },
        {
          type: "mrkdwn",
          text: `*Proposed by*\n\`${escapeMrkdwn(proposal.proposed_by || "unknown")}\``,
        },
        {
          type: "mrkdwn",
          text: `*Proposal ID*\n\`${escapeMrkdwn(proposal.id)}\``,
        },
        {
          type: "mrkdwn",
          text: `*Policy*\n${escapeMrkdwn(truncate(proposal.policy_reason || "explicit proposal", 120))}`,
        },
      ],
    },
  ];

  if (proposal.reason && proposal.reason.trim()) {
    blocks.push({
      type: "section",
      text: {
        type: "mrkdwn",
        text: `*Reason*\n${escapeMrkdwn(truncate(proposal.reason.trim(), 600))}`,
      },
    });
  }

  const changes = Array.isArray(proposal.changes) ? proposal.changes : [];
  if (changes.length > 0) {
    const shown = changes.slice(0, 8).map((ch) => summarizeChange(ch, currentSnapshots));
    if (changes.length > 8) {
      shown.push(`• _…and ${changes.length - 8} more changes_`);
    }
    blocks.push({
      type: "section",
      text: {
        type: "mrkdwn",
        text: truncate(`*Proposed changes (${changes.length})*\n${shown.join("\n")}`, 2900),
      },
    });
  }

  if (proposal.status === "pending") {
    const elements = [
      {
        type: "button",
        action_id: "homestead_proposal_approve",
        text: { type: "plain_text", text: "Approve", emoji: true },
        style: "primary",
        value: proposal.id,
      },
      {
        type: "button",
        action_id: "homestead_proposal_reject",
        text: { type: "plain_text", text: "Reject", emoji: true },
        style: "danger",
        value: proposal.id,
      },
      {
        type: "button",
        action_id: "homestead_proposal_reject_modal",
        text: { type: "plain_text", text: "Reject with reason…", emoji: true },
        value: proposal.id,
      },
    ];
    if (inboxUrl) {
      elements.push({
        type: "button",
        action_id: "homestead_open_console",
        text: { type: "plain_text", text: "Review in Console", emoji: true },
        url: inboxUrl,
      });
    }
    blocks.push({
      type: "actions",
      block_id: `proposal_actions_${proposal.id}`,
      elements,
    });
  } else {
    const parts = [`${statusInfo.emoji} *${statusInfo.label}*`];
    if (proposal.decided_by) {
      parts.push(`by \`${escapeMrkdwn(proposal.decided_by)}\``);
    }
    if (proposal.decision_note) {
      parts.push(`— ${escapeMrkdwn(truncate(proposal.decision_note, 300))}`);
    }
    if (inboxUrl) {
      parts.push(`· <${inboxUrl}|Open Console>`);
    }
    blocks.push({
      type: "context",
      elements: [
        {
          type: "mrkdwn",
          text: parts.join(" "),
        },
      ],
    });
  }

  return {
    text: `[${statusInfo.label}] ${title} (${proposal.id})`,
    blocks,
  };
}

/**
 * Builds a Slack modal view so an approver can provide a rejection reason.
 */
export function buildRejectReasonModal({ proposalId, channelId, messageTs }) {
  return {
    type: "modal",
    callback_id: "homestead_reject_reason_view",
    private_metadata: JSON.stringify({ proposalId, channelId, messageTs }),
    title: {
      type: "plain_text",
      text: "Reject Proposal",
    },
    submit: {
      type: "plain_text",
      text: "Reject",
    },
    close: {
      type: "plain_text",
      text: "Cancel",
    },
    blocks: [
      {
        type: "section",
        text: {
          type: "mrkdwn",
          text: `Rejecting proposal \`${escapeMrkdwn(proposalId)}\`.`,
        },
      },
      {
        type: "input",
        block_id: "reason_block",
        optional: true,
        label: {
          type: "plain_text",
          text: "Reason (optional)",
        },
        element: {
          type: "plain_text_input",
          action_id: "reason_input",
          multiline: true,
          placeholder: {
            type: "plain_text",
            text: "Explain why this change was rejected…",
          },
        },
      },
    ],
  };
}

import { buildProposalMessage } from "./blocks.mjs";
import { normalizeProposalId } from "./homestead.mjs";

/**
 * Coordinates real-time Homestead proposal SSE events and Slack interactive
 * Approve / Reject decisions, keeping Slack cards synced even when proposals
 * are decided elsewhere (Console UI, Mac App, or CLI).
 */
export class ProposalSlackBridge {
  constructor({
    homestead,
    slackClient,
    channelId,
    consoleUrl = "",
    allowedApprovers = [],
    postExistingPending = false,
    reconnectDelayMs = 2000,
    logger = console,
  }) {
    if (!homestead) throw new Error("homestead client is required");
    if (!slackClient) throw new Error("slackClient is required");
    if (!channelId) throw new Error("SLACK_CHANNEL_ID is required");

    this.homestead = homestead;
    this.slack = slackClient;
    this.channelId = channelId;
    this.consoleUrl = consoleUrl;
    this.allowedApprovers = new Set(
      (allowedApprovers || []).map((s) => String(s).trim()).filter(Boolean),
    );
    this.postExistingPending = Boolean(postExistingPending);
    this.reconnectDelayMs = reconnectDelayMs;
    this.logger = logger;

    /** @type {Map<string, { channel: string, ts: string, snapshots: Record<string, any> }>} */
    this.messagesByProposal = new Map();
    /** @type {Set<string>} */
    this.inFlightPosts = new Set();
    this.lastCursor = null;
  }

  isAuthorizedApprover(slackUserId) {
    if (this.allowedApprovers.size === 0) return true;
    return this.allowedApprovers.has(String(slackUserId || "").trim());
  }

  formatSlackActor(user) {
    if (!user) return "Slack user";
    const handle = user.username || user.name || user.id || "unknown";
    if (user.id && handle !== user.id) {
      return `@${handle} (${user.id})`;
    }
    return `@${handle}`;
  }

  async postOrUpdateProposal(proposal, { currentSnapshots = null } = {}) {
    const id = normalizeProposalId(proposal.id || proposal.path);
    const existing = this.messagesByProposal.get(id);

    if (proposal.status === "pending") {
      if (existing) {
        const msg = buildProposalMessage(proposal, {
          consoleUrl: this.consoleUrl,
          currentSnapshots: currentSnapshots || existing.snapshots || {},
        });
        await this.slack.chat.update({
          channel: existing.channel,
          ts: existing.ts,
          ...msg,
        });
        return existing;
      }

      if (this.inFlightPosts.has(id)) return null;
      this.inFlightPosts.add(id);
      try {
        let detail = proposal;
        let snapshots = currentSnapshots || {};
        if (!currentSnapshots) {
          try {
            const fetched = await this.homestead.getProposal(id);
            if (fetched) {
              detail = fetched;
              snapshots = fetched.current_snapshots || {};
            }
          } catch (err) {
            this.logger.warn?.(
              `[homestead-slack] could not load proposal detail for ${id}: ${err.message}`,
            );
          }
        }
        const msg = buildProposalMessage(detail, {
          consoleUrl: this.consoleUrl,
          currentSnapshots: snapshots,
        });
        const posted = await this.slack.chat.postMessage({
          channel: this.channelId,
          ...msg,
        });
        const entry = {
          channel: posted?.channel || this.channelId,
          ts: posted?.ts,
          snapshots,
        };
        if (entry.ts) {
          this.messagesByProposal.set(id, entry);
        }
        return entry;
      } finally {
        this.inFlightPosts.delete(id);
      }
    }

    // Resolved proposal: update the existing Slack card in-place so buttons disappear.
    if (existing?.ts) {
      const msg = buildProposalMessage(proposal, {
        consoleUrl: this.consoleUrl,
        currentSnapshots: currentSnapshots || existing.snapshots || {},
      });
      await this.slack.chat.update({
        channel: existing.channel,
        ts: existing.ts,
        ...msg,
      });
      return existing;
    }
    return null;
  }

  async handleProposalEvent(event) {
    if (event?.cursor) {
      this.lastCursor = String(event.cursor);
    }
    const proposal = event?.record;
    if (!proposal || !proposal.id) return;
    await this.postOrUpdateProposal(proposal);
  }

  async handleApproveAction({ proposalId, slackUser, channelId, messageTs }) {
    const id = normalizeProposalId(proposalId);
    if (!this.isAuthorizedApprover(slackUser?.id)) {
      await this.postEphemeral(
        channelId,
        slackUser?.id,
        "You are not in `SLACK_ALLOWED_APPROVERS` for this Homestead instance.",
      );
      return { ok: false, reason: "unauthorized" };
    }

    const note = `Approved in Slack by ${this.formatSlackActor(slackUser)}`;
    try {
      const res = await this.homestead.approveProposal(id, { note });
      const updated = res?.proposal;
      if (updated) {
        await this.syncMessageAfterDecision(updated, { channelId, messageTs });
      }
      return { ok: true, proposal: updated };
    } catch (err) {
      await this.postEphemeral(
        channelId,
        slackUser?.id,
        `Could not approve \`${id}\`: ${err.message}`,
      );
      return { ok: false, error: err };
    }
  }

  async handleRejectAction({ proposalId, slackUser, reason = "", channelId, messageTs }) {
    const id = normalizeProposalId(proposalId);
    if (!this.isAuthorizedApprover(slackUser?.id)) {
      await this.postEphemeral(
        channelId,
        slackUser?.id,
        "You are not in `SLACK_ALLOWED_APPROVERS` for this Homestead instance.",
      );
      return { ok: false, reason: "unauthorized" };
    }

    const actor = this.formatSlackActor(slackUser);
    const trimmed = String(reason || "").trim();
    const fullReason = trimmed
      ? `Rejected in Slack by ${actor}: ${trimmed}`
      : `Rejected in Slack by ${actor}`;

    try {
      const res = await this.homestead.rejectProposal(id, { reason: fullReason });
      const updated = res?.proposal;
      if (updated) {
        await this.syncMessageAfterDecision(updated, { channelId, messageTs });
      }
      return { ok: true, proposal: updated };
    } catch (err) {
      await this.postEphemeral(
        channelId,
        slackUser?.id,
        `Could not reject \`${id}\`: ${err.message}`,
      );
      return { ok: false, error: err };
    }
  }

  async syncMessageAfterDecision(proposal, { channelId, messageTs }) {
    const id = normalizeProposalId(proposal.id);
    const existing = this.messagesByProposal.get(id);
    const targetChannel = existing?.channel || channelId;
    const targetTs = existing?.ts || messageTs;
    if (!targetChannel || !targetTs) return;

    const snapshots = existing?.snapshots || {};
    this.messagesByProposal.set(id, { channel: targetChannel, ts: targetTs, snapshots });
    const msg = buildProposalMessage(proposal, {
      consoleUrl: this.consoleUrl,
      currentSnapshots: snapshots,
    });
    await this.slack.chat.update({
      channel: targetChannel,
      ts: targetTs,
      ...msg,
    });
  }

  async postEphemeral(channel, user, text) {
    if (!channel || !user || !this.slack.chat?.postEphemeral) return;
    try {
      await this.slack.chat.postEphemeral({ channel, user, text });
    } catch (err) {
      this.logger.warn?.(`[homestead-slack] postEphemeral failed: ${err.message}`);
    }
  }

  async seedPendingIfConfigured() {
    if (!this.postExistingPending) return;
    const pending = await this.homestead.listProposals({ status: "pending", maxPageSize: 50 });
    for (const p of pending) {
      await this.postOrUpdateProposal(p);
    }
  }

  /**
   * Runs the auto-reconnecting SSE loop until `signal` aborts.
   */
  async runStreamLoop({ signal } = {}) {
    await this.seedPendingIfConfigured();

    while (!signal?.aborted) {
      try {
        this.lastCursor = await this.homestead.streamProposals({
          since: this.lastCursor,
          signal,
          onReady: (meta) => {
            if (meta?.cursor && !this.lastCursor) {
              this.lastCursor = String(meta.cursor);
            }
            this.logger.info?.(
              `[homestead-slack] connected to proposal stream (cursor=${this.lastCursor || "latest"})`,
            );
          },
          onEvent: (ev) => this.handleProposalEvent(ev),
        });
      } catch (err) {
        if (signal?.aborted || err?.name === "AbortError") break;
        this.logger.error?.(
          `[homestead-slack] stream error: ${err.message}; reconnecting in ${this.reconnectDelayMs}ms`,
        );
      }

      if (signal?.aborted) break;
      await new Promise((resolve) => {
        const timer = setTimeout(resolve, this.reconnectDelayMs);
        signal?.addEventListener(
          "abort",
          () => {
            clearTimeout(timer);
            resolve();
          },
          { once: true },
        );
      });
    }
  }
}

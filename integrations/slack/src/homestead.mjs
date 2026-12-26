/**
 * Lightweight Homestead REST + SSE client scoped to human-in-the-loop Proposals.
 */
export class HomesteadApiError extends Error {
  constructor(status, message, body = null) {
    super(message);
    this.name = "HomesteadApiError";
    this.status = status;
    this.body = body;
  }
}

export function normalizeProposalId(raw) {
  const s = String(raw || "").trim();
  return s.startsWith("proposals/") ? s.slice("proposals/".length) : s;
}

export class HomesteadProposalsClient {
  constructor({ baseUrl, token, fetchImpl = fetch }) {
    if (!baseUrl) throw new Error("HOMESTEAD_URL is required");
    if (!token) throw new Error("HOMESTEAD_TOKEN is required");
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.token = token;
    this.fetch = fetchImpl;
  }

  async request(method, path, body = undefined) {
    const headers = {
      authorization: `Bearer ${this.token}`,
      "x-homestead-request": "1",
    };
    const init = { method, headers };
    if (body !== undefined) {
      headers["content-type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    const res = await this.fetch(`${this.baseUrl}${path}`, init);
    const text = await res.text();
    let parsed = null;
    if (text) {
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
    }
    if (!res.ok) {
      const msg =
        parsed?.detail ||
        parsed?.title ||
        text ||
        `Homestead request failed (${res.status})`;
      throw new HomesteadApiError(res.status, msg, parsed);
    }
    return parsed;
  }

  async listProposals({ status = "pending", maxPageSize = 50 } = {}) {
    const qs = new URLSearchParams();
    if (status) qs.set("status", status);
    if (maxPageSize) qs.set("max_page_size", String(maxPageSize));
    const query = qs.toString();
    const res = await this.request("GET", `/v1/proposals${query ? `?${query}` : ""}`);
    return res?.results ?? [];
  }

  async getProposal(id) {
    const bare = normalizeProposalId(id);
    return this.request("GET", `/v1/proposals/${encodeURIComponent(bare)}`);
  }

  async approveProposal(id, { note, force = false } = {}) {
    const bare = normalizeProposalId(id);
    const body = { force: Boolean(force) };
    if (note) body.note = note;
    return this.request("POST", `/v1/proposals/${encodeURIComponent(bare)}:approve`, body);
  }

  async rejectProposal(id, { reason } = {}) {
    const bare = normalizeProposalId(id);
    const body = {};
    if (reason) body.reason = reason;
    return this.request("POST", `/v1/proposals/${encodeURIComponent(bare)}:reject`, body);
  }

  /**
   * Opens a Server-Sent Events connection to `/v1/changes:stream?collections=proposals`
   * and invokes `onEvent` for every decoded proposal event.
   *
   * Returns the latest cursor observed before the stream closed.
   */
  async streamProposals({ since = null, signal, onReady, onEvent }) {
    const headers = {
      authorization: `Bearer ${this.token}`,
      accept: "text/event-stream",
      "x-homestead-request": "1",
    };
    if (since) {
      headers["last-event-id"] = String(since);
    }

    const res = await this.fetch(`${this.baseUrl}/v1/changes:stream?collections=proposals`, {
      method: "GET",
      headers,
      signal,
    });
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      throw new HomesteadApiError(
        res.status,
        text || `Failed to open proposal SSE stream (${res.status})`,
      );
    }
    if (!res.body) {
      throw new Error("SSE response had no body stream");
    }

    const reader = res.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    let eventName = "";
    let eventId = "";
    let dataLines = [];
    let lastCursor = since;

    const flushFrame = async () => {
      if (dataLines.length === 0) {
        eventName = "";
        eventId = "";
        return;
      }
      const payload = dataLines.join("\n");
      const currentEvent = eventName || "message";
      const currentId = eventId;
      eventName = "";
      eventId = "";
      dataLines = [];

      let parsed = null;
      try {
        parsed = JSON.parse(payload);
      } catch {
        return;
      }

      if (currentId) {
        lastCursor = currentId;
      } else if (parsed?.cursor) {
        lastCursor = String(parsed.cursor);
      }

      if (currentEvent === "ready") {
        if (onReady) await onReady(parsed);
        return;
      }
      if (currentEvent === "error") {
        throw new HomesteadApiError(
          parsed?.status || 500,
          parsed?.detail || "Homestead SSE stream error",
          parsed,
        );
      }
      if (currentEvent === "upsert" && parsed?.record) {
        if (onEvent) await onEvent(parsed);
      }
    };

    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        for (;;) {
          const newlineIdx = buffer.indexOf("\n");
          if (newlineIdx === -1) break;
          let line = buffer.slice(0, newlineIdx);
          buffer = buffer.slice(newlineIdx + 1);
          if (line.endsWith("\r")) line = line.slice(0, -1);

          if (line === "") {
            await flushFrame();
            continue;
          }
          if (line.startsWith(":")) {
            continue;
          }
          const colonIdx = line.indexOf(":");
          const field = colonIdx === -1 ? line : line.slice(0, colonIdx);
          let val = colonIdx === -1 ? "" : line.slice(colonIdx + 1);
          if (val.startsWith(" ")) val = val.slice(1);

          if (field === "event") eventName = val;
          else if (field === "id") eventId = val;
          else if (field === "data") dataLines.push(val);
        }
      }
      await flushFrame();
    } finally {
      reader.releaseLock();
    }

    return lastCursor;
  }
}

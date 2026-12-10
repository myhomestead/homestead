// Syncs Gmail messages matching a configured query or label using Gmail REST API.
// Uses homestead.net.fetchToBlob with base64url JSON extraction so large PDF
// attachments stream directly to Homestead blobs without bloating JS memory.

const BASE = "https://gmail.googleapis.com/gmail/v1/users/me";

function decodeBase64UrlToUtf8(input) {
  if (!input || typeof input !== "string") return "";
  const b64 = input.replace(/-/g, "+").replace(/_/g, "/");
  const chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  const bytes = [];
  let buf = 0;
  let bits = 0;
  for (let i = 0; i < b64.length; i += 1) {
    const c = b64[i];
    if (c === "=") break;
    const idx = chars.indexOf(c);
    if (idx < 0) continue;
    buf = (buf << 6) | idx;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes.push((buf >> bits) & 0xff);
    }
  }
  let out = "";
  for (let i = 0; i < bytes.length; i += 1) {
    out += String.fromCharCode(bytes[i]);
  }
  try {
    return decodeURIComponent(escape(out));
  } catch (_) {
    return out;
  }
}

function getHeader(headers, name) {
  if (!Array.isArray(headers)) return "";
  const target = name.toLowerCase();
  const found = headers.find((h) => h && String(h.name || "").toLowerCase() === target);
  return found && typeof found.value === "string" ? found.value.trim() : "";
}

function walkParts(part, acc) {
  if (!part || typeof part !== "object") return;
  const mime = String(part.mimeType || "").toLowerCase();
  const fileName = String(part.filename || "").trim();
  const body = part.body || {};

  if (fileName && body.attachmentId) {
    acc.attachments.push({
      attachmentId: body.attachmentId,
      fileName,
      mimeType: mime || "application/octet-stream",
    });
  } else if (mime === "text/plain" && body.data) {
    acc.plain.push(decodeBase64UrlToUtf8(body.data));
  } else if (mime === "text/html" && body.data) {
    acc.html.push(decodeBase64UrlToUtf8(body.data));
  }

  if (Array.isArray(part.parts)) {
    for (const child of part.parts) {
      walkParts(child, acc);
    }
  }
}

function loadLabelMap(state) {
  const cached = state && state.label_map && typeof state.label_map === "object"
    ? state.label_map
    : null;
  if (cached && Object.keys(cached).length > 0) return cached;
  const res = homestead.net.fetch(`${BASE}/labels`);
  if (!res.ok) return {};
  const data = res.json();
  const map = {};
  for (const l of data.labels || []) {
    if (l && l.id && l.name) map[l.id] = l.name;
  }
  homestead.state.update({ label_map: map });
  return map;
}

function resolveSingleLabelId(query, labelMap) {
  const m = /^label:("([^"]+)"|([^\s]+))$/i.exec(query);
  if (!m) return null;
  const target = (m[2] || m[3] || "").toLowerCase();
  if (!target) return null;
  for (const [id, name] of Object.entries(labelMap || {})) {
    if (String(name || "").toLowerCase() === target || String(id || "").toLowerCase() === target) {
      return id;
    }
  }
  return null;
}

function fetchMessageIds(cfg, state, labelMap, isPreview, limit) {
  const query = String(cfg.query || "label:Homestead").trim();
  const lookback = Math.max(1, Number(cfg.lookback_days || 30));

  // Only use Gmail /history incremental sync when the filter is a single label
  // that we can pass via `labelId` (otherwise /history returns the entire inbox).
  const singleLabelId = resolveSingleLabelId(query, labelMap);
  if (!isPreview && state && state.history_id && singleLabelId) {
    const ids = [];
    const seen = {};
    let latestId = state.history_id;
    let historyOk = true;
    for (const hType of ["messageAdded", "labelAdded"]) {
      const hRes = homestead.net.fetch(`${BASE}/history`, {
        query: {
          startHistoryId: String(state.history_id),
          labelId: singleLabelId,
          historyTypes: hType,
          maxResults: String(limit),
        },
      });
      if (!hRes.ok) {
        if (hRes.status === 404) {
          homestead.log("Saved Gmail historyId expired; falling back to search backfill.");
        }
        historyOk = false;
        break;
      }
      const hData = hRes.json();
      if (hData.historyId) latestId = hData.historyId;
      for (const h of hData.history || []) {
        const entries = hType === "messageAdded" ? h.messagesAdded || [] : h.labelsAdded || [];
        for (const item of entries) {
          const mid = item && item.message && item.message.id;
          if (mid && !seen[mid]) {
            seen[mid] = true;
            ids.push(mid);
          }
        }
      }
    }
    if (historyOk) {
      return { ids, nextHistoryId: latestId, fromHistory: true };
    }
  }

  // For compound Gmail search queries (or initial backfill), query Gmail search
  // directly; Homestead's source ledger deduplicates previously ingested messages.
  const windowDays = !isPreview && state && state.history_id ? Math.min(lookback, 7) : lookback;
  const fullQuery = query ? `${query} newer_than:${windowDays}d` : `newer_than:${windowDays}d`;
  const ids = [];
  let pageToken = null;
  while (ids.length < limit) {
    const q = { q: fullQuery, maxResults: String(Math.min(50, limit - ids.length)) };
    if (pageToken) q.pageToken = pageToken;
    const res = homestead.net.fetch(`${BASE}/messages`, { query: q });
    if (!res.ok) {
      throw new Error(`Gmail messages.list failed with HTTP ${res.status}: ${res.text()}`);
    }
    const data = res.json();
    for (const m of data.messages || []) {
      if (m && m.id) ids.push(m.id);
    }
    pageToken = data.nextPageToken || null;
    if (!pageToken) break;
  }
  return { ids, nextHistoryId: null, fromHistory: false };
}

function run(event) {
  const cfg = (event && event.config) || {};
  const isPreview = event && event.type === "preview";
  const maxPerSync = Math.max(1, Math.min(200, Number(cfg.max_messages_per_sync || 50)));
  const limit = isPreview && typeof event.limit === "number" ? event.limit : maxPerSync;
  const includeBodyOnly = cfg.include_body_without_attachments !== false;

  const state = homestead.state.get() || {};
  const labelMap = loadLabelMap(state);
  const { ids, nextHistoryId } = fetchMessageIds(cfg, state, labelMap, isPreview, limit);

  let latestHistoryId = nextHistoryId || state.history_id || null;
  let emitted = 0;

  for (const id of ids) {
    if (emitted >= limit) break;
    const res = homestead.net.fetch(`${BASE}/messages/${id}`, {
      query: { format: "full" },
    });
    if (!res.ok) {
      homestead.log(`Skipping message ${id}: HTTP ${res.status}`);
      continue;
    }
    const msg = res.json();
    if (msg.historyId && (!latestHistoryId || Number(msg.historyId) > Number(latestHistoryId))) {
      latestHistoryId = String(msg.historyId);
    }

    const payload = msg.payload || {};
    const headers = payload.headers || [];
    const subject = getHeader(headers, "Subject") || "(No subject)";
    const from = getHeader(headers, "From");
    const to = getHeader(headers, "To");
    const messageIdHeader = getHeader(headers, "Message-ID");

    const acc = { plain: [], html: [], attachments: [] };
    walkParts(payload, acc);

    if (acc.attachments.length === 0 && !includeBodyOnly) {
      continue;
    }

    const blobs = [];
    const htmlJoined = acc.html.join("\n").trim();
    const plainJoined = acc.plain.join("\n").trim();
    if (htmlJoined) {
      const htmlBlob = homestead.blobs.putText(htmlJoined, {
        mime_type: "text/html",
        file_name: "email.html",
      });
      blobs.push({
        blob: htmlBlob.blob,
        role: "original",
        file_name: "email.html",
        mime_type: "text/html",
      });
    } else if (plainJoined && acc.attachments.length === 0) {
      const txtBlob = homestead.blobs.putText(plainJoined, {
        mime_type: "text/plain",
        file_name: "email.txt",
      });
      blobs.push({
        blob: txtBlob.blob,
        role: "original",
        file_name: "email.txt",
        mime_type: "text/plain",
      });
    }

    for (const att of acc.attachments) {
      const saved = homestead.net.fetchToBlob(
        `${BASE}/messages/${id}/attachments/${att.attachmentId}`,
        {
          mime_type: att.mimeType,
          file_name: att.fileName,
          extract_json_base64: { path: "data", encoding: "base64url" },
        },
      );
      blobs.push({
        blob: saved.blob,
        role: "attachment",
        file_name: att.fileName,
        mime_type: saved.mime_type,
      });
    }

    const rawLabels = Array.isArray(msg.labelIds) ? msg.labelIds : [];
    const labels = rawLabels
      .map((lid) => labelMap[lid] || lid)
      .filter((name) => !["INBOX", "UNREAD", "CATEGORY_UPDATES", "CATEGORY_PERSONAL"].includes(name));

    const internalMs = Number(msg.internalDate || 0);
    const occurredTime =
      internalMs > 0 ? new Date(internalMs).toISOString() : undefined;

    homestead.ingest.emit({
      external_id: `gmail:${msg.id}`,
      kind: "email",
      occurred_time: occurredTime,
      title: subject,
      text: plainJoined || msg.snippet || "",
      blobs,
      data: {
        from,
        to,
        subject,
        message_id: messageIdHeader,
        labels,
        thread_id: msg.threadId || null,
      },
      group_key: msg.threadId ? `gmail:thread:${msg.threadId}` : undefined,
      source_url: null,
      hints: {
        tags: labels,
      },
    });
    emitted += 1;
  }

  if (latestHistoryId && !isPreview) {
    homestead.state.update({ history_id: String(latestHistoryId) });
  }
  homestead.log(`Gmail sync inspected ${ids.length} messages, emitted ${emitted}.`);
}

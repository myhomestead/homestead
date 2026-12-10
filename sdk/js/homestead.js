// Homestead SDK for app pages and shared pages.
//
// Every app origin serves this file at /_homestead/sdk.js, matched to the
// hub's version:
//
//   import { connect } from "/_homestead/sdk.js";
//   const homestead = await connect();
//   const { results } = await homestead.records.list("events", { order_by: "-start_time" });
//
// On an app page, connect() signs the page in as the app, acting for the
// person using it. On a shared page (one opened from an invite), it signs in
// as that guest for that share only, and `homestead.share` is set.
//
// The calls mirror the `homestead` object handlers get, but return promises.

const TOKEN_KEY = "homestead_token";

export class HomesteadError extends Error {
  constructor(status, title, detail, code) {
    super(detail || title || `request failed (${status})`);
    this.name = "HomesteadError";
    this.status = status;
    this.title = title;
    if (code !== undefined && code !== null) this.code = code;
  }
}

// Nested: chores.apps.localhost:8787, chores--sb1.apps.localhost:8787.
// Flat (behind Cloudflare): chores--ellis.example.com, chores--sb1--ellis.example.com.
function parseHost(loc) {
  const host = loc.host;
  const i = host.indexOf(".apps.");
  if (i >= 0) {
    const [app, sandbox] = host.slice(0, i).split("--");
    return { app, sandbox: sandbox || null, hub: host.slice(i + ".apps.".length) };
  }
  const dot = host.indexOf(".");
  if (dot < 0) return null;
  const parts = host.slice(0, dot).split("--");
  const rest = host.slice(dot);
  if (parts.length === 2) return { app: parts[0], sandbox: null, hub: parts[1] + rest };
  if (parts.length === 3) return { app: parts[0], sandbox: parts[1], hub: parts[2] + rest };
  return null;
}

/**
 * The hub's address for an app origin. `http://chores.apps.localhost:8787`
 * → `http://localhost:8787`; a sandbox preview,
 * `http://chores--sb1.apps.localhost:8787` → `http://localhost:8787/sandboxes/sb1`.
 */
export function hubOrigin(loc = globalThis.location) {
  const p = parseHost(loc);
  if (!p) return loc.origin;
  const base = `${loc.protocol}//${p.hub}`;
  return p.sandbox ? `${base}/sandboxes/${p.sandbox}` : base;
}

function appId(loc) {
  const p = parseHost(loc);
  return p ? p.app : null;
}

function takeToken(loc, storage, history) {
  const match = /(?:^#|&)homestead_token=([^&]+)/.exec(loc.hash || "");
  if (match) {
    const token = decodeURIComponent(match[1]);
    try { storage && storage.setItem(TOKEN_KEY, token); } catch (_) { /* private mode */ }
    if (history && history.replaceState) history.replaceState(null, "", loc.pathname + loc.search);
    return token;
  }
  try { return storage ? storage.getItem(TOKEN_KEY) : null; } catch (_) { return null; }
}

/**
 * Connects the page to its Homestead.
 *
 * Options: `fetch`, `location`, `storage`, `history` (for tests or other
 * environments), and `token` to supply one directly.
 */
export async function connect(options = {}) {
  const loc = options.location || globalThis.location;
  const storage = options.storage === undefined ? globalThis.sessionStorage : options.storage;
  const history = options.history || globalThis.history;
  const doFetch = options.fetch || globalThis.fetch.bind(globalThis);
  const shareId = new URLSearchParams(loc.search || "").get("share");
  const app = appId(loc);
  const hub = hubOrigin(loc);
  let token = options.token || takeToken(loc, storage, history);

  const signIn = () => {
    try { storage && storage.removeItem(TOKEN_KEY); } catch (_) { /* ignore */ }
    if (shareId) {
      loc.assign(`${hub}/v1/shares/${shareId}:open`);
    } else if (app) {
      const back = encodeURIComponent(loc.pathname + loc.search);
      loc.assign(`${hub}/v1/apps/${app}:authorizePage?return_to=${back}`);
    }
    return new Promise(() => {}); // the page is navigating away
  };
  if (!token) return signIn();

  function parseProblem(text) {
    if (!text) return null;
    try {
      return JSON.parse(text);
    } catch (_) {
      return null;
    }
  }

  async function requestRaw(method, path, body, extraHeaders = {}, extraInit = {}) {
    const headers = { authorization: `Bearer ${token}`, ...extraHeaders };
    let payload;
    if (body instanceof Blob || (typeof ArrayBuffer !== "undefined" && body instanceof ArrayBuffer)) {
      payload = body;
    } else if (body !== undefined) {
      headers["content-type"] = method === "PATCH" ? "application/merge-patch+json" : "application/json";
      payload = JSON.stringify(body);
    }
    const init = { method, headers, body: payload };
    if (extraInit && extraInit.signal) init.signal = extraInit.signal;
    const res = await doFetch(`/v1/${path}`, init);
    if (res.status === 401) {
      await signIn();
    }
    if (!res.ok) {
      const text = await res.text();
      const data = parseProblem(text);
      throw new HomesteadError(res.status, data && data.title, data && data.detail, data && data.code);
    }
    return res;
  }

  async function request(method, path, body, extraHeaders = {}, extraInit = {}) {
    const res = await requestRaw(method, path, body, extraHeaders, extraInit);
    const text = await res.text();
    return text ? JSON.parse(text) : null;
  }

  const query = (opts = {}) => {
    const q = new URLSearchParams();
    const pick = (snake, camel) => opts[snake] ?? opts[camel];
    const add = (k, v) => { if (v !== undefined && v !== null) q.set(k, String(v)); };
    add("filter", opts.filter);
    add("order_by", pick("order_by", "orderBy"));
    add("max_page_size", pick("max_page_size", "maxPageSize"));
    add("page_token", pick("page_token", "pageToken"));
    add("show_deleted", pick("show_deleted", "showDeleted"));
    add("search", opts.search);
    add("search_mode", pick("search_mode", "searchMode"));
    const s = q.toString();
    return s ? `?${s}` : "";
  };

  async function listAll(collection, opts = {}) {
    const limit = opts.limit === undefined ? 10000 : opts.limit;
    if (limit <= 0) return [];
    const results = [];
    let pageToken = opts.page_token ?? opts.pageToken;
    while (true) {
      const pageOpts = { ...opts };
      delete pageOpts.limit;
      delete pageOpts.pageToken;
      if (pageToken !== undefined && pageToken !== null) {
        pageOpts.page_token = pageToken;
      } else {
        delete pageOpts.page_token;
      }
      const page = await request("GET", `${collection}${query(pageOpts)}`);
      const batch = page && Array.isArray(page.results) ? page.results : [];
      results.push(...batch);
      if (results.length >= limit) {
        return results.slice(0, limit);
      }
      const next = page && page.next_page_token;
      if (!next || next === pageToken) break;
      pageToken = next;
    }
    return results;
  }

  function watch(collection, onChange, opts = {}) {
    const controller = new AbortController();
    let stopped = false;
    const wait = opts.wait ?? 25;
    const initialBackoffMs = opts.initialBackoffMs ?? 1000;
    const maxBackoffMs = opts.maxBackoffMs ?? 15000;

    const sleep = (ms) => new Promise((resolve) => {
      if (stopped || controller.signal.aborted) return resolve();
      const onAbort = () => {
        clearTimeout(timer);
        resolve();
      };
      const timer = setTimeout(() => {
        controller.signal.removeEventListener("abort", onAbort);
        resolve();
      }, ms);
      controller.signal.addEventListener("abort", onAbort, { once: true });
    });

    const matches = (change) => {
      if (collection === "*") return true;
      if (change && typeof change.collection === "string") {
        return change.collection === collection;
      }
      return Boolean(change && typeof change.path === "string" && change.path.startsWith(`${collection}/`));
    };

    const waitForVisible = () => new Promise((resolve) => {
      if (typeof document === "undefined" || !document.hidden) {
        resolve();
        return;
      }
      const done = () => {
        if (stopped || controller.signal.aborted || !document.hidden) {
          document.removeEventListener("visibilitychange", done);
          controller.signal.removeEventListener("abort", done);
          resolve();
        }
      };
      document.addEventListener("visibilitychange", done);
      controller.signal.addEventListener("abort", done, { once: true });
    });

    (async () => {
      let cursor = opts.since !== undefined && opts.since !== null ? String(opts.since) : null;
      let backoff = initialBackoffMs;
      while (!stopped && !controller.signal.aborted) {
        if (typeof document !== "undefined" && document.hidden) {
          await waitForVisible();
          if (stopped || controller.signal.aborted) break;
        }
        try {
          if (cursor === null) {
            const initRes = await request("GET", "changes", undefined, {}, { signal: controller.signal });
            if (stopped || controller.signal.aborted) break;
            cursor = initRes && initRes.next_cursor !== undefined && initRes.next_cursor !== null
              ? String(initRes.next_cursor)
              : "0";
            backoff = initialBackoffMs;
            continue;
          }
          const q = new URLSearchParams({ since: cursor, wait: String(wait) });
          const res = await request("GET", `changes?${q.toString()}`, undefined, {}, { signal: controller.signal });
          if (stopped || controller.signal.aborted) break;
          backoff = initialBackoffMs;
          if (res && res.next_cursor !== undefined && res.next_cursor !== null) {
            cursor = String(res.next_cursor);
          }
          const entries = res && Array.isArray(res.results) ? res.results : [];
          for (const change of entries) {
            if (stopped || controller.signal.aborted) break;
            if (matches(change)) {
              try {
                await onChange(change);
              } catch (cbErr) {
                if (typeof opts.onError === "function") {
                  try { opts.onError(cbErr); } catch (_) { /* ignore */ }
                }
              }
            }
          }
        } catch (err) {
          if (stopped || controller.signal.aborted || (err && err.name === "AbortError")) break;
          if (typeof opts.onError === "function") {
            try { opts.onError(err); } catch (_) { /* ignore */ }
          }
          if (err instanceof HomesteadError && err.status >= 400 && err.status < 500 && err.status !== 408 && err.status !== 429) {
            break;
          }
          await sleep(backoff);
          backoff = Math.min(backoff * 2, maxBackoffMs);
        }
      }
    })();

    return () => {
      stopped = true;
      controller.abort();
    };
  }

  async function streamAi(req = {}, onDelta, opts = {}) {
    const signal = opts && opts.signal;
    const res = await requestRaw(
      "POST",
      "ai:generate",
      { ...(req || {}), stream: true },
      { accept: "text/event-stream" },
      signal ? { signal } : {},
    );

    let eventName = "";
    let dataLines = [];
    let finalResult = null;
    let streamError = null;
    let lineBuf = "";
    let pendingCr = false;

    const dispatchFrame = () => {
      if (dataLines.length === 0 && !eventName) return;
      const evt = eventName || "message";
      const rawData = dataLines.join("\n");
      eventName = "";
      dataLines = [];
      if (!rawData) return;
      let parsed;
      try {
        parsed = JSON.parse(rawData);
      } catch (_) {
        parsed = { text: rawData };
      }
      if (evt === "delta") {
        if (typeof onDelta === "function") {
          onDelta({ text: typeof parsed.text === "string" ? parsed.text : "" });
        }
      } else if (evt === "done") {
        finalResult = parsed;
      } else if (evt === "error") {
        const code = parsed && typeof parsed.code === "string" ? parsed.code : "provider_error";
        const message = parsed && typeof parsed.message === "string" ? parsed.message : "AI stream failed";
        streamError = new HomesteadError(502, code, message, code);
      }
    };

    const handleLine = (line) => {
      if (line === "") {
        dispatchFrame();
        return;
      }
      if (line.startsWith(":")) return;
      const colon = line.indexOf(":");
      const field = colon === -1 ? line : line.slice(0, colon);
      let value = colon === -1 ? "" : line.slice(colon + 1);
      if (value.startsWith(" ")) value = value.slice(1);
      if (field === "event") {
        eventName = value;
      } else if (field === "data") {
        dataLines.push(value);
      }
    };

    const feedText = (chunkText) => {
      if (!chunkText) return;
      let i = 0;
      if (pendingCr) {
        pendingCr = false;
        if (chunkText[0] === "\n") i = 1;
      }
      let start = i;
      for (; i < chunkText.length; i++) {
        const ch = chunkText[i];
        if (ch === "\n" || ch === "\r") {
          lineBuf += chunkText.slice(start, i);
          handleLine(lineBuf);
          lineBuf = "";
          if (ch === "\r") {
            if (i + 1 < chunkText.length) {
              if (chunkText[i + 1] === "\n") i++;
            } else {
              pendingCr = true;
            }
          }
          start = i + 1;
        }
      }
      if (start < chunkText.length) {
        lineBuf += chunkText.slice(start);
      }
    };

    if (res.body && typeof res.body.getReader === "function") {
      const reader = res.body.getReader();
      const decoder = new TextDecoder("utf-8");
      const onAbort = () => {
        reader.cancel().catch(() => {});
      };
      if (signal) {
        if (signal.aborted) {
          await reader.cancel().catch(() => {});
          const err = signal.reason instanceof Error ? signal.reason : Object.assign(new Error("Aborted"), { name: "AbortError" });
          throw err;
        }
        signal.addEventListener("abort", onAbort, { once: true });
      }
      try {
        while (true) {
          const { done, value } = await reader.read();
          if (done) break;
          if (value) {
            feedText(decoder.decode(value, { stream: true }));
          }
          if (streamError) {
            await reader.cancel().catch(() => {});
            throw streamError;
          }
        }
        feedText(decoder.decode());
      } finally {
        if (signal) signal.removeEventListener("abort", onAbort);
      }
    } else if (typeof res.text === "function") {
      feedText(await res.text());
    }

    if (lineBuf.length > 0) {
      handleLine(lineBuf);
      lineBuf = "";
    }
    dispatchFrame();

    if (streamError) throw streamError;
    if (finalResult !== null) return finalResult;
    throw new HomesteadError(502, "Stream ended", "AI stream ended before completing", "provider_error");
  }

  const blobPath = (path) => (path.startsWith("blobs/") ? path : `blobs/${path}`);
  const sharePath = (share) => (share.startsWith("shares/") ? share : `shares/${share}`);
  const runHandler = (handler, input) => request("POST", `apps/${app}:runHandler`, { handler, input });

  const homestead = {
    hub,
    token: () => token,
    me: () => request("GET", "sessions/current"),
    info: () => request("GET", "homestead"),
    types: () => request("GET", "types"),
    /** Runs one of the app's handlers marked "from_pages", for this person. */
    runHandler,
    handlers: {
      run: runHandler,
    },
    state: {
      get: async () => (await request("GET", `apps/${app}/state`)).values,
      update: async (patch) => (await request("PATCH", `apps/${app}/state`, { values: patch })).values,
    },
    records: {
      list: (collection, opts) => request("GET", `${collection}${query(opts)}`),
      listAll,
      get: (path) => request("GET", path),
      create: (collection, body, opts = {}) =>
        request("POST", `${collection}${opts.id ? `?id=${encodeURIComponent(opts.id)}` : ""}`, body),
      update: (path, patch, opts = {}) =>
        request("PATCH", path, patch, opts.etag ? { "if-match": opts.etag } : {}),
      delete: (path) => request("DELETE", path),
      undelete: (path) => request("POST", `${path}:undelete`),
      revisions: (path) => request("GET", `${path}/revisions`),
      watch,
    },
    blobs: {
      get: (path) => request("GET", blobPath(path)),
      /** A URL usable in <img src>, signed with this page's token. */
      url: (path) => `/v1/${blobPath(path)}:download?access_token=${encodeURIComponent(token)}`,
      upload: (file, opts = {}) =>
        request("POST", `blobs${opts.owner ? `?owner=${encodeURIComponent(opts.owner)}` : ""}`, file, {
          "content-type": file.type || "application/octet-stream",
        }),
      download: async (path) => (await requestRaw("GET", `${blobPath(path)}:download`)).blob(),
      downloadText: async (path) => (await requestRaw("GET", `${blobPath(path)}:download`)).text(),
      inspect: (path) => request("GET", `${blobPath(path)}:inspect`),
      reprocess: (path) => request("POST", `${blobPath(path)}:reprocess`),
      mergeToPdf: (blobs) => request("POST", "blobs:mergeToPdf", { blobs }),
      splitPdf: (blob, ranges) => request("POST", "blobs:splitPdf", { blob, ranges }),
      exportZip: async (archiveName, entries) =>
        (await requestRaw("POST", "blobs:exportZip", { archive_name: archiveName, entries })).blob(),
      delete: (path) => request("DELETE", blobPath(path)),
    },
    surfaces: {
      publish: (surface, opts = {}) => {
        const payload = { surface, ...opts };
        if (payload.expire_time === undefined && payload.expireTime !== undefined) {
          payload.expire_time = payload.expireTime;
          delete payload.expireTime;
        }
        return request("POST", `apps/${app}:publishSurface`, payload);
      },
      get: (share) => request("GET", sharePath(share)),
    },
    ai: {
      capabilities: () => request("GET", "ai/capabilities"),
      available: async () => Boolean((await request("GET", "ai/capabilities")).available),
      generate: (req = {}) => request("POST", "ai:generate", { ...(req || {}), stream: false }),
      stream: (req, onDelta, opts = {}) => streamAi(req, onDelta, opts),
      classify: async ({ text, labels, context, tier } = {}) => {
        if (typeof text !== "string" || !text.trim()) {
          throw new HomesteadError(400, "Invalid argument", "classify requires a non-empty text string", "invalid_argument");
        }
        if (!Array.isArray(labels) || labels.length === 0 || !labels.every((l) => typeof l === "string" && l.trim().length > 0)) {
          throw new HomesteadError(400, "Invalid argument", "classify requires a non-empty labels array of strings", "invalid_argument");
        }
        const schema = {
          type: "object",
          required: ["label", "confidence"],
          properties: {
            label: { type: "string", enum: labels },
            confidence: { type: "number" },
          },
        };
        let system = 'Classify the provided text into exactly one of the allowed labels. Return JSON with "label" (one of the allowed labels) and "confidence" (a number from 0 to 1).';
        if (context) system += `\n\nContext: ${context}`;
        const res = await request("POST", "ai:generate", {
          prompt: `Text: ${text}\nAllowed labels: ${labels.join(", ")}`,
          system,
          tier: tier || "fast",
          schema,
          stream: false,
        });
        return res.data;
      },
      extract: async ({ prompt, text, blobs, schema, tier, system, max_tokens } = {}) => {
        if (!schema || typeof schema !== "object" || Array.isArray(schema)) {
          throw new HomesteadError(400, "Invalid argument", "extract requires a schema object", "invalid_argument");
        }
        const parts = [];
        if (typeof prompt === "string" && prompt.trim()) parts.push(prompt.trim());
        if (typeof text === "string" && text.trim()) parts.push(text.trim());
        let finalPrompt = parts.join("\n\n");
        if (!finalPrompt && Array.isArray(blobs) && blobs.length > 0) {
          finalPrompt = "Extract the requested structured data according to the schema.";
        }
        const payload = {
          prompt: finalPrompt,
          schema,
          stream: false,
        };
        if (typeof system === "string" && system.trim()) payload.system = system;
        if (Array.isArray(blobs) && blobs.length > 0) payload.blobs = blobs;
        if (tier) payload.tier = tier;
        if (max_tokens !== undefined) payload.max_tokens = max_tokens;
        const res = await request("POST", "ai:generate", payload);
        return {
          data: res.data,
          tier: res.tier,
          provider_kind: res.provider_kind,
          usage: res.usage,
        };
      },
    },
    share: null,
  };

  if (shareId) {
    homestead.share = {
      id: shareId,
      content: () => request("GET", `shares/${shareId}:content`),
      respond: (response) => request("POST", `shares/${shareId}:respond`, { response }),
    };
  }
  if (options.nav !== false && typeof globalThis.document !== "undefined" && globalThis.document && globalThis.document.body) {
    ensurePwaHead(globalThis.document);
    mountHomeBar(globalThis.document, hub, doFetch, storage, token, loc);
  }
  return homestead;
}

function ensurePwaHead(doc) {
  if (!doc.head || !doc.createElement) return;
  const add = (selector, tag, attrs) => {
    if (doc.head.querySelector(selector)) return;
    const el = doc.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
    doc.head.appendChild(el);
  };
  add('link[rel="manifest"]', "link", { rel: "manifest", href: "/manifest.webmanifest" });
  add('link[rel="icon"]', "link", { rel: "icon", href: "/icon.svg", type: "image/svg+xml" });
  add('link[rel="apple-touch-icon"]', "link", { rel: "apple-touch-icon", href: "/apple-touch-icon.png" });
  add('meta[name="theme-color"]', "meta", { name: "theme-color", content: "#2f6f4e" });
  add('meta[name="apple-mobile-web-app-capable"]', "meta", { name: "apple-mobile-web-app-capable", content: "yes" });
}

function mountHomeBar(doc, hub, doFetch, storage, token, loc) {
  const HIDE_KEY = "homestead_nav_hidden";
  if (doc.getElementById("homestead-nav-bar")) return;
  const parsed = parseHost(loc || (doc.defaultView && doc.defaultView.location) || { host: "" });
  const currentApp = parsed ? parsed.app : null;
  const isSandbox = Boolean(parsed && parsed.sandbox);
  const isShare = Boolean(loc && new URLSearchParams(loc.search || "").get("share"));

  const host = doc.createElement("div");
  host.id = "homestead-nav-bar";
  const root = host.attachShadow ? host.attachShadow({ mode: "open" }) : host;
  const style = doc.createElement("style");
  style.textContent =
    ":host{display:block;position:sticky;top:0;z-index:2147483647;font:14px/1.3 -apple-system,system-ui,sans-serif;--hs-bar-accent:#2f6f4e;}" +
    ".bar{display:flex;align-items:center;justify-content:space-between;gap:10px;padding:7px 14px;" +
    "background:rgba(255,255,255,0.92);backdrop-filter:blur(8px);border-bottom:1px solid #E2E5DF;color:#1C2328;}" +
    ".bar.hidden{display:none;}" +
    ".left,.actions{display:flex;align-items:center;gap:8px;min-width:0;}" +
    "a{color:var(--hs-bar-accent);text-decoration:none;font-weight:600;display:inline-flex;align-items:center;gap:6px;white-space:nowrap;}" +
    "a:hover{opacity:0.82;}" +
    ".pill{font-size:13px;font-weight:500;color:#5A6470;padding:3px 9px;border-radius:999px;background:#F1F3EF;border:0;cursor:pointer;display:inline-flex;align-items:center;gap:4px;font-family:inherit;white-space:nowrap;}" +
    ".pill:hover{color:#1C2328;background:#E6EAE3;opacity:1;}" +
    ".switcher{position:relative;}" +
    ".menu{position:absolute;top:calc(100% + 6px);left:0;min-width:210px;max-width:280px;max-height:70vh;overflow:auto;" +
    "background:#FFFFFF;border:1px solid #E2E5DF;border-radius:12px;box-shadow:0 10px 28px rgba(0,0,0,0.12);padding:5px;display:none;z-index:10;}" +
    ".menu.open{display:block;}" +
    ".menu a{display:flex;align-items:center;justify-content:space-between;gap:8px;padding:7px 10px;border-radius:8px;color:#1C2328;font-size:13px;font-weight:500;}" +
    ".menu a:hover{background:#F1F3EF;opacity:1;}" +
    ".menu a.current{background:#E4F1EA;color:var(--hs-bar-accent);font-weight:600;}" +
    ".menu-sep{height:1px;background:#E2E5DF;margin:4px 6px;}" +
    ".close-btn{background:none;border:0;color:#5A6470;font:inherit;cursor:pointer;padding:2px 6px;border-radius:6px;}" +
    ".close-btn:hover{background:#F1F3EF;color:#1C2328;}" +
    ".restore-pill{position:fixed;top:8px;left:8px;display:none;align-items:center;gap:5px;padding:4px 10px;border-radius:999px;" +
    "background:rgba(255,255,255,0.92);backdrop-filter:blur(8px);border:1px solid #E2E5DF;box-shadow:0 2px 8px rgba(0,0,0,0.08);" +
    "color:var(--hs-bar-accent);font:600 12px/1.2 -apple-system,system-ui,sans-serif;cursor:pointer;}" +
    ".restore-pill.visible{display:inline-flex;}" +
    "@media (prefers-color-scheme: dark){" +
    ".bar,.restore-pill{background:rgba(28,34,31,0.92);border-color:#2C3530;color:#EEF2EE;}" +
    ".pill{background:#242B27;color:#9BA6A0;}" +
    ".pill:hover{background:#2E3833;color:#EEF2EE;}" +
    ".menu{background:#1F2623;border-color:#2C3530;box-shadow:0 10px 28px rgba(0,0,0,0.45);}" +
    ".menu a{color:#EEF2EE;}" +
    ".menu a:hover{background:#29332E;}" +
    ".menu a.current{background:#1A3025;}" +
    ".menu-sep{background:#2C3530;}" +
    ".close-btn{color:#9BA6A0;}" +
    ".close-btn:hover{background:#242B27;color:#EEF2EE;}" +
    "}";

  const bar = doc.createElement("div");
  bar.className = "bar";
  const left = doc.createElement("div");
  left.className = "left";
  const link = doc.createElement("a");
  link.href = `${hub}/`;
  link.textContent = "← Your Homestead";

  const switcherWrap = doc.createElement("div");
  switcherWrap.className = "switcher";
  switcherWrap.style.display = "none";
  const switcherBtn = doc.createElement("button");
  switcherBtn.type = "button";
  switcherBtn.className = "pill";
  switcherBtn.setAttribute("aria-haspopup", "menu");
  switcherBtn.setAttribute("aria-expanded", "false");
  switcherBtn.textContent = "Switch app ▾";
  const switcherMenu = doc.createElement("div");
  switcherMenu.className = "menu";
  switcherMenu.setAttribute("role", "menu");
  switcherBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    const next = !switcherMenu.classList.contains("open");
    switcherMenu.classList.toggle("open", next);
    switcherBtn.setAttribute("aria-expanded", String(next));
  });
  doc.addEventListener("click", () => {
    if (switcherMenu.classList.contains("open")) {
      switcherMenu.classList.remove("open");
      switcherBtn.setAttribute("aria-expanded", "false");
    }
  });
  switcherWrap.append(switcherBtn, switcherMenu);

  const actions = doc.createElement("div");
  actions.className = "actions";

  const close = doc.createElement("button");
  close.type = "button";
  close.className = "close-btn";
  close.title = "Collapse bar";
  close.setAttribute("aria-label", "Collapse Homestead bar");
  close.textContent = "×";

  const restorePill = doc.createElement("button");
  restorePill.type = "button";
  restorePill.className = "restore-pill";
  restorePill.title = "Show Homestead bar";
  restorePill.textContent = "🏡 Home";

  const setCollapsed = (collapsed) => {
    bar.classList.toggle("hidden", collapsed);
    restorePill.classList.toggle("visible", collapsed);
    try {
      if (storage) {
        if (collapsed) storage.setItem(HIDE_KEY, "1");
        else storage.removeItem(HIDE_KEY);
      }
    } catch (_) { /* ignore */ }
  };

  close.addEventListener("click", () => setCollapsed(true));
  restorePill.addEventListener("click", () => setCollapsed(false));

  try {
    if (storage && storage.getItem(HIDE_KEY) === "1") {
      setCollapsed(true);
    }
  } catch (_) { /* ignore */ }

  left.append(link, switcherWrap);
  actions.append(close);
  bar.append(left, actions);
  root.append(style, bar, restorePill);
  doc.body.prepend(host);

  const applyBranding = (h) => {
    if (!h) return;
    const emblem = typeof h.emblem === "string" && h.emblem.trim() ? `${h.emblem.trim()} ` : "";
    if (h.display_name) {
      link.textContent = `← ${emblem}${h.display_name}`;
      restorePill.textContent = `${emblem || "🏡 "}${h.display_name}`;
    }
    if (typeof h.accent_color === "string" && /^#[0-9a-fA-F]{6}$/.test(h.accent_color)) {
      host.style.setProperty("--hs-bar-accent", h.accent_color);
      const meta = doc.head && doc.head.querySelector('meta[name="theme-color"]');
      if (meta) meta.setAttribute("content", h.accent_color);
    }
  };

  const navHeaders = token ? { authorization: `Bearer ${token}` } : {};
  Promise.resolve()
    .then(() => doFetch("/v1/homestead/nav", { headers: navHeaders }))
    .then((r) => (r && r.ok ? r.json() : null))
    .then((nav) => {
      if (!nav) {
        return doFetch("/v1/homestead")
          .then((r) => (r && r.ok ? r.json() : null))
          .then(applyBranding);
      }
      applyBranding(nav);

      const isAdmin = nav.role === "admin";
      const apps = Array.isArray(nav.apps) ? nav.apps : [];
      if (!isSandbox && !isShare && apps.length > 0) {
        switcherMenu.textContent = "";
        for (const a of apps) {
          if (!a || !a.url) continue;
          const item = doc.createElement("a");
          item.href = a.url;
          item.setAttribute("role", "menuitem");
          if (currentApp && a.id === currentApp) item.className = "current";
          item.textContent = a.display_name || a.id;
          switcherMenu.append(item);
        }
        const sep = doc.createElement("div");
        sep.className = "menu-sep";
        const homeItem = doc.createElement("a");
        homeItem.href = `${hub}/`;
        homeItem.setAttribute("role", "menuitem");
        homeItem.textContent = "All apps (Home)";
        switcherMenu.append(sep, homeItem);
        if (isAdmin) {
          const manageItem = doc.createElement("a");
          manageItem.href = `${hub}/#/apps`;
          manageItem.setAttribute("role", "menuitem");
          manageItem.textContent = "Manage & install apps";
          switcherMenu.append(manageItem);
        }
        switcherWrap.style.display = "block";
      }

      if (isAdmin && currentApp && !isSandbox && !isShare) {
        const tweak = doc.createElement("a");
        tweak.className = "pill";
        const curPath = (loc && loc.pathname) || "/";
        tweak.href = `${hub}/#/studio?mode=change&app=${encodeURIComponent(currentApp)}&path=${encodeURIComponent(curPath)}`;
        tweak.textContent = "Tweak";
        tweak.title = "Customize or fix this app in App Studio";
        actions.insertBefore(tweak, close);
      }
    })
    .catch(() => {});
}


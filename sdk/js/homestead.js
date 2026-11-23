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
  constructor(status, title, detail) {
    super(detail || title || `request failed (${status})`);
    this.name = "HomesteadError";
    this.status = status;
    this.title = title;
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
      throw new HomesteadError(res.status, data && data.title, data && data.detail);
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

    (async () => {
      let cursor = opts.since !== undefined && opts.since !== null ? String(opts.since) : null;
      let backoff = initialBackoffMs;
      while (!stopped && !controller.signal.aborted) {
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
    notify: (people, message, opts = {}) =>
      request("POST", `apps/${app}:notify`, { people, message, ...(opts || {}) }),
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
    mountHomeBar(globalThis.document, hub, doFetch, storage);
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
  add('link[rel="apple-touch-icon"]', "link", { rel: "apple-touch-icon", href: "/icon.svg" });
  add('meta[name="theme-color"]', "meta", { name: "theme-color", content: "#1F6F5C" });
  add('meta[name="apple-mobile-web-app-capable"]', "meta", { name: "apple-mobile-web-app-capable", content: "yes" });
}

function mountHomeBar(doc, hub, doFetch, storage) {
  const HIDE_KEY = "homestead_nav_hidden";
  try {
    if (storage && storage.getItem(HIDE_KEY) === "1") return;
  } catch (_) { /* ignore */ }
  if (doc.getElementById("homestead-nav-bar")) return;
  const host = doc.createElement("div");
  host.id = "homestead-nav-bar";
  const root = host.attachShadow ? host.attachShadow({ mode: "open" }) : host;
  const style = doc.createElement("style");
  style.textContent =
    ":host{display:block;position:sticky;top:0;z-index:2147483647;font:14px/1.3 -apple-system,system-ui,sans-serif;}" +
    ".bar{display:flex;align-items:center;justify-content:space-between;gap:12px;padding:7px 14px;" +
    "background:#FFFFFF;border-bottom:1px solid #E2E5DF;color:#1C2328;}" +
    "a{color:#1F6F5C;text-decoration:none;font-weight:600;display:inline-flex;align-items:center;gap:6px;}" +
    "a:hover{color:#16503F;}" +
    "button{background:none;border:0;color:#5A6470;font:inherit;cursor:pointer;padding:2px 6px;border-radius:6px;}" +
    "button:hover{background:#F1F3EF;color:#1C2328;}";
  const bar = doc.createElement("div");
  bar.className = "bar";
  const link = doc.createElement("a");
  link.href = `${hub}/`;
  link.textContent = "← Your Homestead";
  const close = doc.createElement("button");
  close.type = "button";
  close.title = "Hide bar";
  close.setAttribute("aria-label", "Hide Homestead bar");
  close.textContent = "×";
  close.addEventListener("click", () => {
    try { storage && storage.setItem(HIDE_KEY, "1"); } catch (_) { /* ignore */ }
    host.remove();
  });
  bar.append(link, close);
  root.append(style, bar);
  doc.body.prepend(host);
  // Fill in the household's real name asynchronously without blocking app render.
  Promise.resolve()
    .then(() => doFetch("/v1/homestead"))
    .then((r) => (r && r.ok ? r.json() : null))
    .then((h) => {
      if (h && h.display_name) link.textContent = `← ${h.display_name}`;
    })
    .catch(() => {});
}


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

  async function request(method, path, body, extraHeaders = {}) {
    const headers = { authorization: `Bearer ${token}`, ...extraHeaders };
    let payload;
    if (body instanceof Blob || (typeof ArrayBuffer !== "undefined" && body instanceof ArrayBuffer)) {
      payload = body;
    } else if (body !== undefined) {
      headers["content-type"] = method === "PATCH" ? "application/merge-patch+json" : "application/json";
      payload = JSON.stringify(body);
    }
    const res = await doFetch(`/v1/${path}`, { method, headers, body: payload });
    const text = await res.text();
    const data = text ? JSON.parse(text) : null;
    if (res.status === 401) {
      await signIn();
    }
    if (!res.ok) throw new HomesteadError(res.status, data && data.title, data && data.detail);
    return data;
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

  const homestead = {
    hub,
    token: () => token,
    me: () => request("GET", "sessions/current"),
    /** Runs one of the app's handlers marked "from_pages", for this person. */
    runHandler: (handler, input) => request("POST", `apps/${app}:runHandler`, { handler, input }),
    state: {
      get: async () => (await request("GET", `apps/${app}/state`)).values,
      update: async (patch) => (await request("PATCH", `apps/${app}/state`, { values: patch })).values,
    },
    records: {
      list: (collection, opts) => request("GET", `${collection}${query(opts)}`),
      get: (path) => request("GET", path),
      create: (collection, body, opts = {}) =>
        request("POST", `${collection}${opts.id ? `?id=${encodeURIComponent(opts.id)}` : ""}`, body),
      update: (path, patch, opts = {}) =>
        request("PATCH", path, patch, opts.etag ? { "if-match": opts.etag } : {}),
      delete: (path) => request("DELETE", path),
      revisions: (path) => request("GET", `${path}/revisions`),
    },
    blobs: {
      get: (path) => request("GET", path),
      /** A URL usable in <img src>, signed with this page's token. */
      url: (path) => `/v1/${path}:download?access_token=${encodeURIComponent(token)}`,
      upload: (file, opts = {}) =>
        request("POST", `blobs${opts.owner ? `?owner=${encodeURIComponent(opts.owner)}` : ""}`, file, {
          "content-type": file.type || "application/octet-stream",
        }),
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


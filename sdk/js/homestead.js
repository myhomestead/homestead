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
// App pages automatically get offline-first caching and a persistent mutation
// outbox (IndexedDB in browsers, in-memory fallback otherwise) plus service
// worker registration so apps stay usable offline and sync on reconnect.
//
// The calls mirror the `homestead` object handlers get, but return promises.

const TOKEN_KEY = "homestead_token";
const OFFLINE_ID_PREFIX = "off_";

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

function defaultTokenStorage(isSandbox, isShare) {
  if (!isSandbox && !isShare) {
    try {
      if (typeof globalThis.localStorage !== "undefined" && globalThis.localStorage) {
        return globalThis.localStorage;
      }
    } catch (_) { /* private mode */ }
  }
  try {
    return typeof globalThis.sessionStorage !== "undefined" ? globalThis.sessionStorage : null;
  } catch (_) {
    return null;
  }
}

function takeToken(loc, storage, history, fallbackStorage = null) {
  const match = /(?:^#|&)homestead_token=([^&]+)/.exec(loc.hash || "");
  if (match) {
    const token = decodeURIComponent(match[1]);
    try { storage && storage.setItem(TOKEN_KEY, token); } catch (_) { /* private mode */ }
    if (history && history.replaceState) history.replaceState(null, "", loc.pathname + loc.search);
    return token;
  }
  try {
    const existing = storage ? storage.getItem(TOKEN_KEY) : null;
    if (existing) return existing;
  } catch (_) { /* ignore */ }
  if (fallbackStorage && fallbackStorage !== storage) {
    try {
      const legacy = fallbackStorage.getItem(TOKEN_KEY);
      if (legacy) {
        try { storage && storage.setItem(TOKEN_KEY, legacy); } catch (_) { /* ignore */ }
        return legacy;
      }
    } catch (_) { /* ignore */ }
  }
  return null;
}

// ---- Offline cache & outbox helpers ----------------------------------------

function isPlainObject(v) {
  return Boolean(v && typeof v === "object" && !Array.isArray(v));
}

function cloneJson(v) {
  if (v === undefined || v === null || typeof v !== "object") return v;
  try {
    return JSON.parse(JSON.stringify(v));
  } catch (_) {
    return v;
  }
}

function applyMergePatch(target, patch) {
  if (!isPlainObject(patch)) return cloneJson(patch);
  const out = isPlainObject(target) ? cloneJson(target) : {};
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) {
      delete out[k];
    } else if (isPlainObject(v)) {
      out[k] = applyMergePatch(out[k], v);
    } else {
      out[k] = cloneJson(v);
    }
  }
  return out;
}

function replaceStringDeep(val, from, to) {
  if (val === from) return to;
  if (Array.isArray(val)) return val.map((item) => replaceStringDeep(item, from, to));
  if (isPlainObject(val)) {
    const out = {};
    for (const [k, v] of Object.entries(val)) {
      out[k] = replaceStringDeep(v, from, to);
    }
    return out;
  }
  return val;
}

function randomOfflineId() {
  const alphabet = "abcdefghijklmnopqrstuvwxyz0123456789";
  let suffix = "";
  if (typeof globalThis.crypto !== "undefined" && globalThis.crypto && typeof globalThis.crypto.getRandomValues === "function") {
    const bytes = new Uint8Array(10);
    globalThis.crypto.getRandomValues(bytes);
    for (const b of bytes) suffix += alphabet[b % alphabet.length];
  } else {
    for (let i = 0; i < 10; i++) suffix += alphabet[Math.floor(Math.random() * alphabet.length)];
  }
  return `${OFFLINE_ID_PREFIX}${suffix}`;
}

function collectionFromPath(path) {
  if (typeof path !== "string") return null;
  const idx = path.indexOf("/");
  return idx > 0 ? path.slice(0, idx) : null;
}

function isNetworkError(err) {
  if (!err) return false;
  if (err instanceof HomesteadError) return false;
  if (err.name === "AbortError") return false;
  return true;
}

function getFieldValue(record, field) {
  if (!record || typeof record !== "object") return undefined;
  const parts = field.split(".");
  let cur = record;
  for (const p of parts) {
    if (cur === null || cur === undefined || typeof cur !== "object") return undefined;
    cur = cur[p];
  }
  return cur;
}

function compareValues(a, b) {
  if (a === b) return 0;
  if (a === undefined || a === null) return 1;
  if (b === undefined || b === null) return -1;
  if (typeof a === "number" && typeof b === "number") return a - b;
  if (typeof a === "boolean" && typeof b === "boolean") return a === b ? 0 : a ? 1 : -1;
  return String(a).localeCompare(String(b));
}

function sortRecords(records, orderBy) {
  if (!orderBy || typeof orderBy !== "string") return records;
  const clauses = orderBy
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean)
    .map((part) => {
      if (part.startsWith("-")) return { field: part.slice(1).trim(), desc: true };
      const [field, dir] = part.split(/\s+/);
      return { field, desc: Boolean(dir && dir.toLowerCase() === "desc") };
    })
    .filter((c) => c.field);
  if (clauses.length === 0) return records;
  return [...records].sort((a, b) => {
    for (const c of clauses) {
      const cmp = compareValues(getFieldValue(a, c.field), getFieldValue(b, c.field));
      if (cmp !== 0) return c.desc ? -cmp : cmp;
    }
    return 0;
  });
}

function parseSimpleLiteral(raw) {
  const s = raw.trim();
  if (s === "true") return { ok: true, value: true };
  if (s === "false") return { ok: true, value: false };
  if (s === "null") return { ok: true, value: null };
  if ((s.startsWith('"') && s.endsWith('"')) || (s.startsWith("'") && s.endsWith("'"))) {
    return { ok: true, value: s.slice(1, -1) };
  }
  if (/^-?\d+(?:\.\d+)?$/.test(s)) return { ok: true, value: Number(s) };
  return { ok: false, value: undefined };
}

function filterRecordsSimple(records, filter) {
  if (!filter || typeof filter !== "string" || !filter.trim()) return records;
  const parts = filter.split("&&").map((p) => p.trim()).filter(Boolean);
  const predicates = [];
  for (const part of parts) {
    const m = /^([a-zA-Z_][a-zA-Z0-9_.]*)\s*(==|!=)\s*(.+)$/.exec(part);
    if (!m) return records; // Complex CEL expression: return cached records unfiltered rather than dropping valid ones.
    const lit = parseSimpleLiteral(m[3]);
    if (!lit.ok) return records;
    predicates.push({ field: m[1], op: m[2], value: lit.value });
  }
  return records.filter((rec) =>
    predicates.every((p) => {
      const actual = getFieldValue(rec, p.field);
      const eq = p.value === null ? actual === null || actual === undefined : actual === p.value;
      return p.op === "==" ? eq : !eq;
    }),
  );
}

/**
 * Creates an in-memory offline store compatible with `connect({ offlineStore })`.
 * Useful for deterministic tests and as a fallback when IndexedDB is unavailable.
 */
export function createMemoryOfflineStore() {
  const records = new Map(); // path -> { path, collection, record }
  const meta = new Map(); // key -> value
  let outbox = [];

  return {
    async getRecord(path) {
      const entry = records.get(path);
      return entry ? cloneJson(entry.record) : null;
    },
    async putRecord(collection, record) {
      if (!record || !record.path) return;
      const coll = collection || collectionFromPath(record.path);
      if (!coll) return;
      records.set(record.path, { path: record.path, collection: coll, record: cloneJson(record) });
    },
    async putRecords(collection, list, replaceCollection = false, keepPaths = null) {
      if (replaceCollection) {
        const keep = keepPaths || new Set();
        for (const [p, entry] of records.entries()) {
          if (entry.collection === collection && !keep.has(p)) {
            records.delete(p);
          }
        }
      }
      for (const rec of list) {
        if (rec && rec.path) {
          records.set(rec.path, { path: rec.path, collection, record: cloneJson(rec) });
        }
      }
    },
    async deleteRecord(path) {
      records.delete(path);
    },
    async listRecords(collection) {
      const out = [];
      for (const entry of records.values()) {
        if (entry.collection === collection) out.push(cloneJson(entry.record));
      }
      return out;
    },
    async getMeta(key) {
      return meta.has(key) ? cloneJson(meta.get(key)) : undefined;
    },
    async setMeta(key, value) {
      if (value === undefined) meta.delete(key);
      else meta.set(key, cloneJson(value));
    },
    async getOutbox() {
      return cloneJson(outbox);
    },
    async setOutbox(items) {
      outbox = cloneJson(items);
    },
    async clearRecords() {
      records.clear();
      meta.clear();
    },
  };
}

function createIndexedDbOfflineStore(dbName) {
  let dbPromise = null;
  let fallback = null;

  const openDb = () => {
    if (fallback) return Promise.resolve(null);
    if (dbPromise) return dbPromise;
    if (typeof globalThis.indexedDB === "undefined" || !globalThis.indexedDB) {
      fallback = createMemoryOfflineStore();
      return Promise.resolve(null);
    }
    dbPromise = new Promise((resolve) => {
      try {
        const req = globalThis.indexedDB.open(dbName, 1);
        req.onupgradeneeded = () => {
          const db = req.result;
          if (!db.objectStoreNames.contains("records")) {
            const store = db.createObjectStore("records", { keyPath: "path" });
            store.createIndex("by_collection", "collection", { unique: false });
          }
          if (!db.objectStoreNames.contains("meta")) {
            db.createObjectStore("meta", { keyPath: "key" });
          }
          if (!db.objectStoreNames.contains("outbox")) {
            db.createObjectStore("outbox", { keyPath: "id" });
          }
        };
        req.onsuccess = () => resolve(req.result);
        req.onerror = () => {
          fallback = createMemoryOfflineStore();
          resolve(null);
        };
      } catch (_) {
        fallback = createMemoryOfflineStore();
        resolve(null);
      }
    });
    return dbPromise;
  };

  const runTx = async (storeNames, mode, fn) => {
    const db = await openDb();
    if (!db) return null;
    return new Promise((resolve, reject) => {
      const tx = db.transaction(storeNames, mode);
      let result;
      tx.oncomplete = () => resolve(result);
      tx.onerror = () => reject(tx.error || new Error("IndexedDB transaction failed"));
      tx.onabort = () => reject(tx.error || new Error("IndexedDB transaction aborted"));
      fn(tx, (v) => { result = v; });
    });
  };

  const withStore = async (opName, fn, fallbackFn) => {
    try {
      const db = await openDb();
      if (!db) return await fallbackFn(fallback);
      return await fn();
    } catch (_) {
      if (!fallback) fallback = createMemoryOfflineStore();
      return await fallbackFn(fallback);
    }
  };

  return {
    getRecord(path) {
      return withStore(
        "getRecord",
        () =>
          runTx(["records"], "readonly", (tx, set) => {
            const req = tx.objectStore("records").get(path);
            req.onsuccess = () => set(req.result ? cloneJson(req.result.record) : null);
          }),
        (fb) => fb.getRecord(path),
      );
    },
    putRecord(collection, record) {
      if (!record || !record.path) return Promise.resolve();
      const coll = collection || collectionFromPath(record.path);
      if (!coll) return Promise.resolve();
      return withStore(
        "putRecord",
        () =>
          runTx(["records"], "readwrite", (tx) => {
            tx.objectStore("records").put({ path: record.path, collection: coll, record: cloneJson(record) });
          }),
        (fb) => fb.putRecord(coll, record),
      );
    },
    putRecords(collection, list, replaceCollection = false, keepPaths = null) {
      return withStore(
        "putRecords",
        () =>
          runTx(["records"], "readwrite", (tx) => {
            const store = tx.objectStore("records");
            const writeAll = () => {
              for (const rec of list) {
                if (rec && rec.path) {
                  store.put({ path: rec.path, collection, record: cloneJson(rec) });
                }
              }
            };
            if (!replaceCollection) {
              writeAll();
              return;
            }
            const keep = keepPaths || new Set();
            const idx = store.index("by_collection");
            const cursorReq = idx.openCursor(globalThis.IDBKeyRange.only(collection));
            cursorReq.onsuccess = () => {
              const cursor = cursorReq.result;
              if (cursor) {
                if (!keep.has(cursor.primaryKey)) {
                  cursor.delete();
                }
                cursor.continue();
              } else {
                writeAll();
              }
            };
          }),
        (fb) => fb.putRecords(collection, list, replaceCollection, keepPaths),
      );
    },
    deleteRecord(path) {
      return withStore(
        "deleteRecord",
        () =>
          runTx(["records"], "readwrite", (tx) => {
            tx.objectStore("records").delete(path);
          }),
        (fb) => fb.deleteRecord(path),
      );
    },
    listRecords(collection) {
      return withStore(
        "listRecords",
        () =>
          runTx(["records"], "readonly", (tx, set) => {
            const idx = tx.objectStore("records").index("by_collection");
            const req = idx.getAll(globalThis.IDBKeyRange.only(collection));
            req.onsuccess = () => set((req.result || []).map((r) => cloneJson(r.record)));
          }),
        (fb) => fb.listRecords(collection),
      );
    },
    getMeta(key) {
      return withStore(
        "getMeta",
        () =>
          runTx(["meta"], "readonly", (tx, set) => {
            const req = tx.objectStore("meta").get(key);
            req.onsuccess = () => set(req.result ? cloneJson(req.result.value) : undefined);
          }),
        (fb) => fb.getMeta(key),
      );
    },
    setMeta(key, value) {
      return withStore(
        "setMeta",
        () =>
          runTx(["meta"], "readwrite", (tx) => {
            const store = tx.objectStore("meta");
            if (value === undefined) store.delete(key);
            else store.put({ key, value: cloneJson(value) });
          }),
        (fb) => fb.setMeta(key, value),
      );
    },
    getOutbox() {
      return withStore(
        "getOutbox",
        () =>
          runTx(["outbox"], "readonly", (tx, set) => {
            const req = tx.objectStore("outbox").getAll();
            req.onsuccess = () => {
              const items = (req.result || []).sort((a, b) => a.id - b.id);
              set(cloneJson(items));
            };
          }),
        (fb) => fb.getOutbox(),
      );
    },
    setOutbox(items) {
      return withStore(
        "setOutbox",
        () =>
          runTx(["outbox"], "readwrite", (tx) => {
            const store = tx.objectStore("outbox");
            store.clear();
            for (const item of items) {
              store.put(cloneJson(item));
            }
          }),
        (fb) => fb.setOutbox(items),
      );
    },
    clearRecords() {
      return withStore(
        "clearRecords",
        () =>
          runTx(["records", "meta"], "readwrite", (tx) => {
            tx.objectStore("records").clear();
            tx.objectStore("meta").clear();
          }),
        (fb) => fb.clearRecords(),
      );
    },
  };
}

/**
 * Connects the page to its Homestead.
 *
 * Options: `fetch`, `location`, `storage`, `history` (for tests or other
 * environments), `token` to supply one directly, `offline` (default true for
 * app pages; false to disable caching/queueing), and `offlineStore` for custom
 * or in-memory persistence.
 */
export async function connect(options = {}) {
  const loc = options.location || globalThis.location;
  const parsed = parseHost(loc);
  const app = parsed ? parsed.app : null;
  const isSandbox = Boolean(parsed && parsed.sandbox);
  const shareId = new URLSearchParams(loc.search || "").get("share");
  const isShare = Boolean(shareId);
  const storage =
    options.storage === undefined
      ? defaultTokenStorage(isSandbox, isShare)
      : options.storage;
  const legacySession =
    options.storage === undefined && !isSandbox && !isShare
      ? (() => {
          try { return typeof globalThis.sessionStorage !== "undefined" ? globalThis.sessionStorage : null; }
          catch (_) { return null; }
        })()
      : null;
  const history = options.history || globalThis.history;
  const doFetch = options.fetch || globalThis.fetch.bind(globalThis);
  const hub = hubOrigin(loc);
  let token = options.token || takeToken(loc, storage, history, legacySession);

  const signIn = () => {
    try { storage && storage.removeItem(TOKEN_KEY); } catch (_) { /* ignore */ }
    if (legacySession && legacySession !== storage) {
      try { legacySession.removeItem(TOKEN_KEY); } catch (_) { /* ignore */ }
    }
    if (shareId) {
      loc.assign(`${hub}/v1/shares/${shareId}:open`);
    } else if (app) {
      const back = encodeURIComponent(loc.pathname + loc.search);
      loc.assign(`${hub}/v1/apps/${app}:authorizePage?return_to=${back}`);
    }
    return new Promise(() => {}); // the page is navigating away
  };
  if (!token) return signIn();

  const offlineEnabled = options.offline !== false && !isShare;
  const dbName = `homestead_offline_${app || "app"}${parsed && parsed.sandbox ? `_sb_${parsed.sandbox}` : ""}`;
  const offlineStore = offlineEnabled
    ? (options.offlineStore || createIndexedDbOfflineStore(dbName))
    : null;

  const isBrowserOffline = () =>
    !options.fetch &&
    typeof globalThis.navigator !== "undefined" &&
    globalThis.navigator &&
    globalThis.navigator.onLine === false;

  // Offline runtime state
  let onlineState = !isBrowserOffline();
  let syncingState = false;
  let lastSyncTime = null;
  let cachedOutbox = [];
  let cachedConflicts = [];
  let nextMutationId = 1;
  let syncInFlight = null;
  let retryTimer = null;
  let retryDelayMs = 3000;
  const statusListeners = new Set();
  const watchObservers = new Set(); // { collection, onChange }

  const snapshotStatus = () => ({
    online: onlineState,
    pending: cachedOutbox.length,
    syncing: syncingState,
    lastSyncTime,
    conflicts: cloneJson(cachedConflicts),
  });

  const notifyStatus = () => {
    const snap = snapshotStatus();
    for (const fn of statusListeners) {
      try { fn(snap); } catch (_) { /* ignore */ }
    }
  };

  const setOnline = (next) => {
    if (onlineState !== next) {
      onlineState = next;
      notifyStatus();
    }
  };

  const emitWatchChange = (change) => {
    if (!change || !change.path) return;
    const coll = change.collection || collectionFromPath(change.path);
    for (const obs of watchObservers) {
      if (obs.collection === "*" || obs.collection === coll) {
        try { obs.onChange(change); } catch (_) { /* ignore */ }
      }
    }
  };

  const clearRetryTimer = () => {
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
  };

  const scheduleSyncRetry = () => {
    if (!offlineEnabled || cachedOutbox.length === 0 || retryTimer !== null) return;
    const delay = retryDelayMs;
    retryDelayMs = Math.min(retryDelayMs * 2, 30000);
    retryTimer = setTimeout(() => {
      retryTimer = null;
      if (cachedOutbox.length > 0 && !isBrowserOffline()) {
        syncOutbox().catch(() => {});
      }
    }, delay);
    if (retryTimer && typeof retryTimer.unref === "function") {
      retryTimer.unref();
    }
  };

  if (offlineEnabled && offlineStore) {
    try {
      const [loadedOutbox, loadedConflicts, savedLastSync] = await Promise.all([
        offlineStore.getOutbox(),
        offlineStore.getMeta("conflicts"),
        offlineStore.getMeta("last_sync_time"),
      ]);
      if (Array.isArray(loadedOutbox)) {
        cachedOutbox = loadedOutbox;
        for (const item of cachedOutbox) {
          if (typeof item.id === "number" && item.id >= nextMutationId) {
            nextMutationId = item.id + 1;
          }
        }
      }
      if (Array.isArray(loadedConflicts)) {
        cachedConflicts = loadedConflicts;
      }
      if (typeof savedLastSync === "string") {
        lastSyncTime = savedLastSync;
      }
    } catch (_) { /* ignore store init errors */ }
  }

  function parseProblem(text) {
    if (!text) return null;
    try {
      return JSON.parse(text);
    } catch (_) {
      return null;
    }
  }

  async function requestRaw(method, path, body, extraHeaders = {}, extraInit = {}) {
    if (!extraInit.forceNetwork && offlineEnabled && isBrowserOffline()) {
      setOnline(false);
      throw new TypeError("Offline");
    }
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
    let res;
    try {
      res = await doFetch(`/v1/${path}`, init);
    } catch (err) {
      if (isNetworkError(err)) {
        setOnline(false);
      }
      throw err;
    }
    setOnline(true);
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

  async function persistOutbox() {
    if (offlineStore) {
      await offlineStore.setOutbox(cachedOutbox);
    }
    notifyStatus();
  }

  async function persistConflicts() {
    if (offlineStore) {
      await offlineStore.setMeta("conflicts", cachedConflicts);
    }
    notifyStatus();
  }

  function pendingPathsForCollection(collection) {
    const set = new Set();
    for (const item of cachedOutbox) {
      if (item.collection === collection && item.path) set.add(item.path);
      else if (item.path && collectionFromPath(item.path) === collection) set.add(item.path);
    }
    return set;
  }

  function applyOutboxToCollection(collection, baseRecords) {
    const byPath = new Map();
    for (const rec of baseRecords) {
      if (rec && rec.path) byPath.set(rec.path, cloneJson(rec));
    }
    for (const item of cachedOutbox) {
      const itemColl = item.collection || collectionFromPath(item.path);
      if (itemColl !== collection) continue;
      if (item.op === "create" && item.path) {
        if (!byPath.has(item.path)) {
          const now = item.created_at || new Date().toISOString();
          const id = item.path.slice(collection.length + 1);
          byPath.set(item.path, {
            ...cloneJson(item.body || {}),
            id,
            path: item.path,
            owner: "household",
            create_time: now,
            update_time: now,
            etag: '"offline"',
          });
        }
      } else if (item.op === "update" && item.path) {
        const cur = byPath.get(item.path);
        if (cur) {
          const merged = applyMergePatch(cur, item.body);
          merged.update_time = item.updated_at || item.created_at || cur.update_time;
          byPath.set(item.path, merged);
        }
      } else if (item.op === "delete" && item.path) {
        byPath.delete(item.path);
      }
    }
    return [...byPath.values()];
  }

  function applyOutboxToState(baseState) {
    let out = isPlainObject(baseState) ? cloneJson(baseState) : {};
    for (const item of cachedOutbox) {
      if (item.op === "state_update" && isPlainObject(item.body)) {
        out = applyMergePatch(out, item.body);
      }
    }
    return out;
  }

  async function enqueueCreate(collection, body, opts = {}) {
    const now = new Date().toISOString();
    const id = opts.id || randomOfflineId();
    const path = `${collection}/${id}`;
    const record = {
      ...cloneJson(body || {}),
      id,
      path,
      owner: "household",
      create_time: now,
      update_time: now,
      etag: '"offline"',
    };
    cachedOutbox.push({
      id: nextMutationId++,
      op: "create",
      collection,
      path,
      tempPath: opts.id ? null : path,
      body: cloneJson(body || {}),
      opts: opts.id ? { id: opts.id } : {},
      created_at: now,
      attempts: 0,
    });
    if (offlineStore) {
      await offlineStore.putRecord(collection, record);
    }
    await persistOutbox();
    scheduleSyncRetry();
    return record;
  }

  async function enqueueUpdate(path, patch, opts = {}) {
    const now = new Date().toISOString();
    const collection = collectionFromPath(path);
    const existing = offlineStore ? await offlineStore.getRecord(path) : null;
    const base = existing || {
      id: collection ? path.slice(collection.length + 1) : path,
      path,
      owner: "household",
      create_time: now,
      etag: opts.etag || '"offline"',
    };
    const updated = applyMergePatch(base, patch);
    updated.path = path;
    updated.update_time = now;

    // Coalesce into an existing queued create or update for the same path.
    const pendingCreate = cachedOutbox.find((m) => m.op === "create" && m.path === path);
    if (pendingCreate) {
      pendingCreate.body = applyMergePatch(pendingCreate.body, patch);
      pendingCreate.updated_at = now;
    } else {
      const pendingUpdate = cachedOutbox.find((m) => m.op === "update" && m.path === path);
      if (pendingUpdate) {
        pendingUpdate.body = applyMergePatch(pendingUpdate.body, patch);
        pendingUpdate.updated_at = now;
        if (!pendingUpdate.opts?.etag && opts.etag) {
          pendingUpdate.opts = { ...(pendingUpdate.opts || {}), etag: opts.etag };
        }
      } else {
        cachedOutbox.push({
          id: nextMutationId++,
          op: "update",
          collection,
          path,
          body: cloneJson(patch),
          opts: opts.etag ? { etag: opts.etag } : {},
          created_at: now,
          updated_at: now,
          attempts: 0,
        });
      }
    }

    if (offlineStore && collection) {
      await offlineStore.putRecord(collection, updated);
    }
    await persistOutbox();
    scheduleSyncRetry();
    return updated;
  }

  async function enqueueDelete(path) {
    const now = new Date().toISOString();
    const collection = collectionFromPath(path);
    const createIdx = cachedOutbox.findIndex((m) => m.op === "create" && m.path === path);
    if (createIdx >= 0) {
      // Never reached the server — cancel the pending create and any patches on it.
      cachedOutbox = cachedOutbox.filter((m) => m.path !== path);
    } else {
      // Drop superseded updates for this path, then queue delete (deduping duplicate deletes).
      cachedOutbox = cachedOutbox.filter((m) => !(m.path === path && (m.op === "update" || m.op === "delete")));
      cachedOutbox.push({
        id: nextMutationId++,
        op: "delete",
        collection,
        path,
        created_at: now,
        attempts: 0,
      });
    }
    if (offlineStore) {
      await offlineStore.deleteRecord(path);
    }
    await persistOutbox();
    if (cachedOutbox.length > 0) scheduleSyncRetry();
    return { path, deleted: true };
  }

  async function enqueueUndelete(path) {
    const now = new Date().toISOString();
    const collection = collectionFromPath(path);
    const delIdx = cachedOutbox.findIndex((m) => m.op === "delete" && m.path === path);
    if (delIdx >= 0) {
      cachedOutbox.splice(delIdx, 1);
    } else {
      cachedOutbox.push({
        id: nextMutationId++,
        op: "undelete",
        collection,
        path,
        created_at: now,
        attempts: 0,
      });
    }
    await persistOutbox();
    if (cachedOutbox.length > 0) scheduleSyncRetry();
    return { path };
  }

  async function enqueueStateUpdate(patch) {
    const now = new Date().toISOString();
    const cached = (offlineStore ? await offlineStore.getMeta("state") : null) || {};
    const merged = applyMergePatch(applyOutboxToState(cached), patch);
    const existing = cachedOutbox.find((m) => m.op === "state_update");
    if (existing) {
      existing.body = applyMergePatch(existing.body, patch);
      existing.updated_at = now;
    } else {
      cachedOutbox.push({
        id: nextMutationId++,
        op: "state_update",
        body: cloneJson(patch),
        created_at: now,
        updated_at: now,
        attempts: 0,
      });
    }
    if (offlineStore) {
      await offlineStore.setMeta("state", merged);
    }
    await persistOutbox();
    scheduleSyncRetry();
    return merged;
  }

  async function remapTempPath(tempPath, realRecord) {
    if (!tempPath || !realRecord || !realRecord.path || tempPath === realRecord.path) return;
    const realPath = realRecord.path;
    const collection = collectionFromPath(realPath) || collectionFromPath(tempPath);
    for (const item of cachedOutbox) {
      if (item.path === tempPath) item.path = realPath;
      if (item.body !== undefined) item.body = replaceStringDeep(item.body, tempPath, realPath);
    }
    if (offlineStore) {
      await offlineStore.deleteRecord(tempPath);
      if (collection) await offlineStore.putRecord(collection, realRecord);
      // Also update any cached records in other collections that referenced tempPath (e.g. store ref).
      const synced = (await offlineStore.getMeta("synced_collections")) || [];
      for (const coll of synced) {
        const list = await offlineStore.listRecords(coll);
        for (const rec of list) {
          const updated = replaceStringDeep(rec, tempPath, realPath);
          if (JSON.stringify(updated) !== JSON.stringify(rec)) {
            await offlineStore.putRecord(coll, updated);
          }
        }
      }
    }
    emitWatchChange({ op: "remove", path: tempPath, collection, local: true });
    emitWatchChange({ op: "upsert", path: realPath, collection, record: realRecord, local: true });
  }

  async function syncOutbox() {
    if (!offlineEnabled) {
      return { synced: 0, remaining: 0, conflicts: [] };
    }
    if (syncInFlight) return syncInFlight;
    syncInFlight = (async () => {
      if (cachedOutbox.length === 0) {
        clearRetryTimer();
        return { synced: 0, remaining: 0, conflicts: cloneJson(cachedConflicts) };
      }
      syncingState = true;
      notifyStatus();
      let synced = 0;
      try {
        while (cachedOutbox.length > 0) {
          const item = cachedOutbox[0];
          item.attempts = (item.attempts || 0) + 1;
          try {
            if (item.op === "create") {
              const idParam = item.opts && item.opts.id ? `?id=${encodeURIComponent(item.opts.id)}` : "";
              const created = await request("POST", `${item.collection}${idParam}`, item.body, {}, { forceNetwork: true });
              cachedOutbox.shift();
              if (item.tempPath && created && created.path && item.tempPath !== created.path) {
                await remapTempPath(item.tempPath, created);
              } else if (offlineStore && created && created.path) {
                await offlineStore.putRecord(item.collection, created);
                emitWatchChange({ op: "upsert", path: created.path, collection: item.collection, record: created, local: true });
              }
            } else if (item.op === "update") {
              const hdrs = item.opts && item.opts.etag ? { "if-match": item.opts.etag } : {};
              const updated = await request("PATCH", item.path, item.body, hdrs, { forceNetwork: true });
              cachedOutbox.shift();
              if (offlineStore && updated && updated.path) {
                await offlineStore.putRecord(collectionFromPath(updated.path), updated);
                emitWatchChange({ op: "upsert", path: updated.path, collection: collectionFromPath(updated.path), record: updated, local: true });
              }
            } else if (item.op === "delete") {
              try {
                await request("DELETE", item.path, undefined, {}, { forceNetwork: true });
              } catch (delErr) {
                if (!(delErr instanceof HomesteadError && delErr.status === 404)) throw delErr;
              }
              cachedOutbox.shift();
              if (offlineStore) await offlineStore.deleteRecord(item.path);
              emitWatchChange({ op: "remove", path: item.path, collection: item.collection || collectionFromPath(item.path), local: true });
            } else if (item.op === "undelete") {
              const restored = await request("POST", `${item.path}:undelete`, undefined, {}, { forceNetwork: true });
              cachedOutbox.shift();
              if (offlineStore && restored && restored.path) {
                await offlineStore.putRecord(collectionFromPath(restored.path), restored);
                emitWatchChange({ op: "upsert", path: restored.path, collection: collectionFromPath(restored.path), record: restored, local: true });
              }
            } else if (item.op === "state_update") {
              const res = await request("PATCH", `apps/${app}/state`, { values: item.body }, {}, { forceNetwork: true });
              cachedOutbox.shift();
              if (offlineStore && res && res.values) {
                await offlineStore.setMeta("state", res.values);
              }
            } else {
              cachedOutbox.shift();
            }
            synced += 1;
            retryDelayMs = 3000;
            lastSyncTime = new Date().toISOString();
            if (offlineStore) await offlineStore.setMeta("last_sync_time", lastSyncTime);
            await persistOutbox();
          } catch (err) {
            if (isNetworkError(err)) {
              item.last_error = err && err.message ? err.message : "Network unavailable";
              await persistOutbox();
              scheduleSyncRetry();
              break;
            }
            if (err instanceof HomesteadError && (err.status >= 500 || err.status === 408 || err.status === 429)) {
              item.last_error = err.message;
              await persistOutbox();
              scheduleSyncRetry();
              break;
            }
            // Non-retriable 4xx (400/403/404/409/412): move to conflicts so it never blocks subsequent mutations.
            cachedOutbox.shift();
            cachedConflicts.push({
              id: item.id,
              mutation: cloneJson(item),
              status: err instanceof HomesteadError ? err.status : 0,
              message: err && err.message ? err.message : "Sync failed",
              failed_at: new Date().toISOString(),
            });
            await persistConflicts();
            await persistOutbox();
          }
        }
        if (cachedOutbox.length === 0) {
          clearRetryTimer();
        }
      } finally {
        syncingState = false;
        syncInFlight = null;
        notifyStatus();
      }
      return { synced, remaining: cachedOutbox.length, conflicts: cloneJson(cachedConflicts) };
    })();
    return syncInFlight;
  }

  async function markCollectionSynced(collection) {
    if (!offlineStore) return;
    const list = (await offlineStore.getMeta("synced_collections")) || [];
    if (!list.includes(collection)) {
      list.push(collection);
      await offlineStore.setMeta("synced_collections", list);
    }
  }

  async function isCollectionSynced(collection) {
    if (!offlineStore) return false;
    const list = (await offlineStore.getMeta("synced_collections")) || [];
    return list.includes(collection);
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

  async function listFromCache(collection, opts = {}) {
    const qKey = `query:${collection}:${query(opts)}`;
    const synced = await isCollectionSynced(collection);
    const hasPending = pendingPathsForCollection(collection).size > 0;
    const cachedQuery = await offlineStore.getMeta(qKey);
    if (!synced && !hasPending && !cachedQuery) {
      return null;
    }
    let records;
    if (opts.filter && cachedQuery && Array.isArray(cachedQuery.results)) {
      records = applyOutboxToCollection(collection, cachedQuery.results);
      records = filterRecordsSimple(records, opts.filter);
    } else {
      const stored = await offlineStore.listRecords(collection);
      records = applyOutboxToCollection(collection, stored);
      if (opts.filter) records = filterRecordsSimple(records, opts.filter);
    }
    records = sortRecords(records, opts.order_by ?? opts.orderBy);
    const maxPage = opts.max_page_size ?? opts.maxPageSize;
    if (typeof maxPage === "number" && maxPage > 0 && records.length > maxPage) {
      records = records.slice(0, maxPage);
    }
    if (typeof opts.limit === "number" && opts.limit >= 0 && records.length > opts.limit) {
      records = records.slice(0, opts.limit);
    }
    return records;
  }

  async function listRecords(collection, opts = {}) {
    const qs = query(opts);
    try {
      const page = await request("GET", `${collection}${qs}`);
      if (offlineEnabled && offlineStore && page && Array.isArray(page.results)) {
        const isFullUnfiltered =
          !opts.filter &&
          !opts.search &&
          !(opts.page_token ?? opts.pageToken) &&
          !page.next_page_token;
        await offlineStore.putRecords(
          collection,
          page.results,
          isFullUnfiltered,
          pendingPathsForCollection(collection),
        );
        await markCollectionSynced(collection);
        if (opts.filter || opts.search) {
          await offlineStore.setMeta(`query:${collection}:${qs}`, page);
        }
        if (cachedOutbox.length > 0) {
          return {
            ...page,
            results: sortRecords(
              applyOutboxToCollection(collection, page.results),
              opts.order_by ?? opts.orderBy,
            ),
          };
        }
      }
      return page;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await listFromCache(collection, opts);
        if (cached !== null) {
          return { results: cached };
        }
      }
      throw err;
    }
  }

  async function listAll(collection, opts = {}) {
    const limit = opts.limit === undefined ? 10000 : opts.limit;
    if (limit <= 0) return [];
    const results = [];
    let pageToken = opts.page_token ?? opts.pageToken;
    try {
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
          const trimmed = results.slice(0, limit);
          if (offlineEnabled && offlineStore) {
            await offlineStore.putRecords(collection, trimmed, false);
            await markCollectionSynced(collection);
          }
          return trimmed;
        }
        const next = page && page.next_page_token;
        if (!next || next === pageToken) break;
        pageToken = next;
      }
      if (offlineEnabled && offlineStore) {
        const isFullUnfiltered =
          !opts.filter &&
          !opts.search &&
          !(opts.page_token ?? opts.pageToken);
        await offlineStore.putRecords(
          collection,
          results,
          isFullUnfiltered,
          pendingPathsForCollection(collection),
        );
        await markCollectionSynced(collection);
        if (opts.filter || opts.search) {
          await offlineStore.setMeta(`query:${collection}:${query(opts)}`, { results });
        }
        if (cachedOutbox.length > 0) {
          const merged = applyOutboxToCollection(collection, results);
          const filtered = opts.filter ? filterRecordsSimple(merged, opts.filter) : merged;
          return sortRecords(filtered, opts.order_by ?? opts.orderBy).slice(0, limit);
        }
      }
      return results;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await listFromCache(collection, { ...opts, limit });
        if (cached !== null) return cached;
      }
      throw err;
    }
  }

  async function getRecord(path) {
    try {
      const rec = await request("GET", path);
      if (offlineEnabled && offlineStore && rec && rec.path) {
        await offlineStore.putRecord(collectionFromPath(rec.path), rec);
        if (cachedOutbox.some((m) => m.path === path)) {
          const overlaid = applyOutboxToCollection(collectionFromPath(path), [rec]);
          if (overlaid.length === 0) {
            throw new HomesteadError(404, "Not found", `${path} deleted offline`);
          }
          return overlaid[0];
        }
      }
      return rec;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        if (cachedOutbox.some((m) => m.op === "delete" && m.path === path)) {
          throw new HomesteadError(404, "Not found", `${path} deleted offline`);
        }
        const cached = await offlineStore.getRecord(path);
        if (cached) return cached;
      }
      throw err;
    }
  }

  async function createRecord(collection, body, opts = {}) {
    const idParam = opts.id ? `?id=${encodeURIComponent(opts.id)}` : "";
    try {
      const created = await request("POST", `${collection}${idParam}`, body);
      if (offlineEnabled && offlineStore && created && created.path) {
        await offlineStore.putRecord(collection, created);
      }
      return created;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueCreate(collection, body, opts);
      }
      throw err;
    }
  }

  async function updateRecord(path, patch, opts = {}) {
    // If this record only exists in the local offline outbox so far, coalesce directly
    // so we never send a PATCH for a temporary offline path before its CREATE flushes.
    if (offlineEnabled && cachedOutbox.some((m) => m.op === "create" && m.path === path)) {
      const updated = await enqueueUpdate(path, patch, opts);
      if (!isBrowserOffline()) syncOutbox().catch(() => {});
      return updated;
    }
    try {
      const updated = await request("PATCH", path, patch, opts.etag ? { "if-match": opts.etag } : {});
      if (offlineEnabled && offlineStore && updated && updated.path) {
        await offlineStore.putRecord(collectionFromPath(updated.path), updated);
      }
      return updated;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueUpdate(path, patch, opts);
      }
      throw err;
    }
  }

  async function deleteRecord(path) {
    if (offlineEnabled && cachedOutbox.some((m) => m.op === "create" && m.path === path)) {
      return await enqueueDelete(path);
    }
    try {
      const res = await request("DELETE", path);
      if (offlineEnabled && offlineStore) {
        await offlineStore.deleteRecord(path);
      }
      return res;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueDelete(path);
      }
      throw err;
    }
  }

  async function undeleteRecord(path) {
    try {
      const restored = await request("POST", `${path}:undelete`);
      if (offlineEnabled && offlineStore && restored && restored.path) {
        await offlineStore.putRecord(collectionFromPath(restored.path), restored);
      }
      return restored;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueUndelete(path);
      }
      throw err;
    }
  }

  async function cachedMetaRequest(metaKey, path) {
    try {
      const res = await request("GET", path);
      if (offlineEnabled && offlineStore && res !== undefined) {
        await offlineStore.setMeta(metaKey, res);
      }
      return res;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await offlineStore.getMeta(metaKey);
        if (cached !== undefined) return cached;
      }
      throw err;
    }
  }

  async function getAppState() {
    try {
      const res = await request("GET", `apps/${app}/state`);
      const values = res && res.values ? res.values : {};
      if (offlineEnabled && offlineStore) {
        await offlineStore.setMeta("state", values);
        if (cachedOutbox.some((m) => m.op === "state_update")) {
          return applyOutboxToState(values);
        }
      }
      return values;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await offlineStore.getMeta("state");
        if (cached !== undefined) return applyOutboxToState(cached);
      }
      throw err;
    }
  }

  async function updateAppState(patch) {
    try {
      const res = await request("PATCH", `apps/${app}/state`, { values: patch });
      const values = res && res.values ? res.values : {};
      if (offlineEnabled && offlineStore) {
        await offlineStore.setMeta("state", values);
      }
      return values;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueStateUpdate(patch);
      }
      throw err;
    }
  }

  function watch(collection, onChange, opts = {}) {
    const controller = new AbortController();
    let stopped = false;
    const wait = opts.wait ?? 25;
    const initialBackoffMs = opts.initialBackoffMs ?? 1000;
    const maxBackoffMs = opts.maxBackoffMs ?? 15000;
    const observer = { collection, onChange };
    watchObservers.add(observer);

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
            if (offlineEnabled && cachedOutbox.length > 0) {
              syncOutbox().catch(() => {});
            }
            continue;
          }
          const q = new URLSearchParams({ since: cursor, wait: String(wait) });
          const res = await request("GET", `changes?${q.toString()}`, undefined, {}, { signal: controller.signal });
          if (stopped || controller.signal.aborted) break;
          backoff = initialBackoffMs;
          if (offlineEnabled && cachedOutbox.length > 0) {
            syncOutbox().catch(() => {});
          }
          if (res && res.next_cursor !== undefined && res.next_cursor !== null) {
            cursor = String(res.next_cursor);
          }
          const entries = res && Array.isArray(res.results) ? res.results : [];
          for (const change of entries) {
            if (stopped || controller.signal.aborted) break;
            if (offlineEnabled && offlineStore && change && change.path) {
              if (!cachedOutbox.some((m) => m.path === change.path)) {
                if (change.op === "remove") {
                  offlineStore.deleteRecord(change.path).catch(() => {});
                } else if (change.record) {
                  const coll = change.collection || collectionFromPath(change.path);
                  if (coll) {
                    offlineStore.putRecord(coll, change.record).catch(() => {});
                  }
                }
              }
            }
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
      watchObservers.delete(observer);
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
      let parsedData;
      try {
        parsedData = JSON.parse(rawData);
      } catch (_) {
        parsedData = { text: rawData };
      }
      if (evt === "delta") {
        if (typeof onDelta === "function") {
          onDelta({ text: typeof parsedData.text === "string" ? parsedData.text : "" });
        }
      } else if (evt === "done") {
        finalResult = parsedData;
      } else if (evt === "error") {
        const code = parsedData && typeof parsedData.code === "string" ? parsedData.code : "provider_error";
        const message = parsedData && typeof parsedData.message === "string" ? parsedData.message : "AI stream failed";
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

  const offline = {
    status: () => snapshotStatus(),
    subscribe: (listener) => {
      if (typeof listener !== "function") return () => {};
      statusListeners.add(listener);
      try { listener(snapshotStatus()); } catch (_) { /* ignore */ }
      return () => {
        statusListeners.delete(listener);
      };
    },
    sync: () => syncOutbox(),
    pending: async () => cloneJson(cachedOutbox),
    isPending: (path) => cachedOutbox.some((m) => m.path === path),
    clearCache: async (opts = {}) => {
      if (offlineStore) {
        await offlineStore.clearRecords();
        if (opts && opts.includePending) {
          cachedOutbox = [];
          cachedConflicts = [];
          clearRetryTimer();
          await offlineStore.setOutbox([]);
        } else {
          await offlineStore.setMeta("conflicts", cachedConflicts);
          if (lastSyncTime) await offlineStore.setMeta("last_sync_time", lastSyncTime);
        }
      }
      notifyStatus();
    },
    discardConflict: async (id) => {
      cachedConflicts = cachedConflicts.filter((c) => c.id !== id);
      await persistConflicts();
    },
  };

  if (offlineEnabled && typeof globalThis.window !== "undefined" && globalThis.window && typeof globalThis.window.addEventListener === "function") {
    globalThis.window.addEventListener("online", () => {
      setOnline(true);
      if (cachedOutbox.length > 0) {
        syncOutbox().catch(() => {});
      }
    });
    globalThis.window.addEventListener("offline", () => {
      setOnline(false);
    });
    if (typeof globalThis.document !== "undefined" && globalThis.document && typeof globalThis.document.addEventListener === "function") {
      globalThis.document.addEventListener("visibilitychange", () => {
        if (!globalThis.document.hidden && cachedOutbox.length > 0 && !isBrowserOffline()) {
          syncOutbox().catch(() => {});
        }
      });
    }
    if (cachedOutbox.length > 0 && !isBrowserOffline()) {
      syncOutbox().catch(() => {});
    }
  }

  // Register the platform-controlled app service worker so the app shell opens offline.
  if (
    offlineEnabled &&
    !isSandbox &&
    typeof globalThis.navigator !== "undefined" &&
    globalThis.navigator &&
    "serviceWorker" in globalThis.navigator &&
    typeof globalThis.navigator.serviceWorker?.register === "function"
  ) {
    globalThis.navigator.serviceWorker.register("/sw.js").catch(() => {});
  }

  const homestead = {
    hub,
    token: () => token,
    me: () => cachedMetaRequest("me", "sessions/current"),
    info: () => cachedMetaRequest("info", "homestead"),
    types: () => cachedMetaRequest("types", "types"),
    offline,
    /** Runs one of the app's handlers marked "from_pages", for this person. */
    runHandler,
    handlers: {
      run: runHandler,
    },
    state: {
      get: getAppState,
      update: updateAppState,
    },
    records: {
      list: listRecords,
      listAll,
      get: getRecord,
      create: createRecord,
      update: updateRecord,
      delete: deleteRecord,
      undelete: undeleteRecord,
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
    mountHomeBar(globalThis.document, hub, doFetch, storage, token, loc, offlineEnabled ? offline : null);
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

function mountHomeBar(doc, hub, doFetch, storage, token, loc, offline) {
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
    ".offline-pill{display:none;font-size:12px;font-weight:600;padding:3px 9px;border-radius:999px;border:1px solid #E2D3B2;background:#FDF6E7;color:#8A5A00;cursor:pointer;align-items:center;gap:5px;font-family:inherit;white-space:nowrap;}" +
    ".offline-pill.visible{display:inline-flex;}" +
    ".offline-pill.syncing{border-color:#C6DFD2;background:#EAF5EE;color:#1F5A3D;}" +
    ".offline-pill.error{border-color:#EBC3C3;background:#FDECEC;color:#9B2226;}" +
    ".offline-dot{width:7px;height:7px;border-radius:999px;background:currentColor;flex:none;}" +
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
    ".offline-pill{border-color:#5A4520;background:#322814;color:#F3C669;}" +
    ".offline-pill.syncing{border-color:#264D39;background:#182E22;color:#7FD1A6;}" +
    ".offline-pill.error{border-color:#5B2626;background:#331919;color:#F29B9B;}" +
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

  const offlinePill = doc.createElement("button");
  offlinePill.type = "button";
  offlinePill.className = "offline-pill";
  const offlineDot = doc.createElement("span");
  offlineDot.className = "offline-dot";
  const offlineLabel = doc.createElement("span");
  offlinePill.append(offlineDot, offlineLabel);
  if (offline && typeof offline.subscribe === "function") {
    offlinePill.addEventListener("click", () => {
      offline.sync().catch(() => {});
    });
    offline.subscribe((st) => {
      offlinePill.classList.remove("visible", "syncing", "error");
      if (st.syncing) {
        offlinePill.classList.add("visible", "syncing");
        offlineLabel.textContent = st.pending > 0 ? `Syncing ${st.pending}…` : "Syncing…";
        offlinePill.title = "Syncing offline edits with your Homestead";
      } else if (!st.online) {
        offlinePill.classList.add("visible");
        offlineLabel.textContent = st.pending > 0 ? `Offline · ${st.pending} queued` : "Offline";
        offlinePill.title = "Working from cached data — edits will sync when reconnected";
      } else if (st.pending > 0) {
        offlinePill.classList.add("visible", "syncing");
        offlineLabel.textContent = `${st.pending} queued · Sync`;
        offlinePill.title = "Click to sync queued changes now";
      } else if (st.conflicts && st.conflicts.length > 0) {
        offlinePill.classList.add("visible", "error");
        offlineLabel.textContent = `Sync issue (${st.conflicts.length})`;
        offlinePill.title = st.conflicts.map((c) => c.message).join("; ");
      }
    });
  }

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
  actions.append(offlinePill, close);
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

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
// The calls expose Homestead AEP records, blobs, links, AI, and automation APIs.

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

/**
 * Type guard for AEP-151 Long-Running Operations returned on `202 Accepted`
 * when a mutation requires human approval through Proposals.
 */
export function isOperation(val) {
  return Boolean(
    val &&
      typeof val === "object" &&
      typeof val.path === "string" &&
      val.path.startsWith("operations/") &&
      typeof val.done === "boolean",
  );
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

function encodePathSegments(path) {
  return String(path || "")
    .replace(/^\/+|\/+$/g, "")
    .split("/")
    .map((seg) => encodeURIComponent(seg))
    .join("/");
}

function collectionFromPath(path) {
  if (typeof path !== "string") return null;
  const trimmed = path.replace(/^\/+|\/+$/g, "");
  if (!trimmed) return null;
  const segs = trimmed.split("/");
  if (segs.length < 2 || segs.length % 2 !== 0) return null;
  const colls = [];
  for (let i = 0; i < segs.length; i += 2) {
    if (!segs[i] || !segs[i + 1]) return null;
    colls.push(segs[i]);
  }
  return colls.join("/");
}

function collectionEndpointFromPath(path) {
  if (typeof path !== "string") return null;
  const trimmed = path.replace(/^\/+|\/+$/g, "");
  const segs = trimmed.split("/");
  if (segs.length < 2 || segs.length % 2 !== 0) return null;
  return segs.slice(0, -1).join("/");
}

function resolveCollectionEndpoint(collection, parent) {
  const cleanColl = String(collection || "").replace(/^\/+|\/+$/g, "");
  const cleanParent = typeof parent === "string" ? parent.replace(/^\/+|\/+$/g, "") : "";
  if (cleanParent) {
    const leaf = cleanColl.includes("/") ? cleanColl.slice(cleanColl.lastIndexOf("/") + 1) : cleanColl;
    return `${cleanParent}/${leaf}`;
  }
  return cleanColl;
}

function collectionKeyFromEndpoint(endpoint) {
  const trimmed = String(endpoint || "").replace(/^\/+|\/+$/g, "");
  if (!trimmed) return "";
  const segs = trimmed.split("/");
  if (segs.length === 1) return segs[0];
  if (segs.length % 2 === 1) {
    const colls = [];
    for (let i = 0; i < segs.length; i += 2) {
      colls.push(segs[i]);
    }
    return colls.join("/");
  }
  return trimmed;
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

// ---- AEP-160 CEL builder & offline evaluator -------------------------------

function formatCelString(str) {
  return `"${String(str).replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

function formatCelValue(val) {
  if (val === null) return "null";
  if (typeof val === "boolean") return val ? "true" : "false";
  if (typeof val === "number") {
    if (!Number.isFinite(val)) throw new TypeError("CEL numeric literal must be finite");
    return String(val);
  }
  if (typeof val === "string") return formatCelString(val);
  if (val instanceof Date) return `timestamp(${formatCelString(val.toISOString())})`;
  if (val && typeof val === "object" && typeof val.__celTimestamp === "string") {
    return `timestamp(${formatCelString(val.__celTimestamp)})`;
  }
  throw new TypeError(`Unsupported CEL literal value: ${typeof val}`);
}

function makeCelExpr(text) {
  const expr = {
    __celExpr: true,
    toString() {
      return text;
    },
    and(other) {
      return cel.and(expr, other);
    },
    or(other) {
      return cel.or(expr, other);
    },
    not() {
      return cel.not(expr);
    },
  };
  return expr;
}

function exprText(item) {
  if (!item) return "";
  if (typeof item === "string") return item.trim();
  if (typeof item.toString === "function") return String(item.toString()).trim();
  return "";
}

function createFieldProxy(prefix) {
  const cmp = (op, val) => makeCelExpr(`${prefix} ${op} ${formatCelValue(val)}`);
  const methods = {
    eq: (v) => cmp("==", v),
    ne: (v) => cmp("!=", v),
    lt: (v) => cmp("<", v),
    lte: (v) => cmp("<=", v),
    gt: (v) => cmp(">", v),
    gte: (v) => cmp(">=", v),
    contains: (v) => makeCelExpr(`${prefix}.contains(${formatCelValue(v)})`),
    startsWith: (v) => makeCelExpr(`${prefix}.startsWith(${formatCelValue(v)})`),
    endsWith: (v) => makeCelExpr(`${prefix}.endsWith(${formatCelValue(v)})`),
    in: (values) => {
      if (!Array.isArray(values)) throw new TypeError("cel .in() expects an array");
      return makeCelExpr(`${prefix} in [${values.map(formatCelValue).join(", ")}]`);
    },
    isNull: () => makeCelExpr(`${prefix} == null`),
    isNotNull: () => makeCelExpr(`${prefix} != null`),
    path: () => prefix,
  };
  return new Proxy(methods, {
    get(target, prop) {
      if (typeof prop === "symbol") return undefined;
      if (prefix && Object.prototype.hasOwnProperty.call(target, prop)) {
        return target[prop];
      }
      const nextPath = prefix ? `${prefix}.${prop}` : prop;
      return createFieldProxy(nextPath);
    },
  });
}

function resolveFieldPath(field) {
  const p = typeof field === "string" ? field : typeof field?.path === "function" ? field.path() : "";
  if (!p || !/^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/.test(p)) {
    throw new TypeError(`Invalid CEL field path: ${field}`);
  }
  return p;
}

/**
 * Type-safe AEP-160 CEL expression builder aligned with `crates/core/src/filter.rs`.
 */
export const cel = {
  field(path) {
    if (typeof path !== "string" || !/^[a-zA-Z_][a-zA-Z0-9_.]*$/.test(path)) {
      throw new TypeError(`Invalid CEL field path: ${path}`);
    }
    return createFieldProxy(path);
  },
  proxy() {
    return createFieldProxy("");
  },
  timestamp(value) {
    const iso = value instanceof Date ? value.toISOString() : String(value);
    return { __celTimestamp: iso };
  },
  has(field) {
    return makeCelExpr(`has(${resolveFieldPath(field)})`);
  },
  in(value, field) {
    return makeCelExpr(`${formatCelValue(value)} in ${resolveFieldPath(field)}`);
  },
  expr(raw) {
    return makeCelExpr(String(raw));
  },
  and(...exprs) {
    const parts = exprs.map(exprText).filter(Boolean);
    if (parts.length === 0) return makeCelExpr("");
    if (parts.length === 1) return makeCelExpr(parts[0]);
    return makeCelExpr(parts.map((p) => `(${p})`).join(" && "));
  },
  or(...exprs) {
    const parts = exprs.map(exprText).filter(Boolean);
    if (parts.length === 0) return makeCelExpr("");
    if (parts.length === 1) return makeCelExpr(parts[0]);
    return makeCelExpr(parts.map((p) => `(${p})`).join(" || "));
  },
  not(expr) {
    const s = exprText(expr);
    return makeCelExpr(s ? `!(${s})` : "");
  },
};

function resolveFilterOption(opts = {}) {
  const parts = [];
  if (opts.filter !== undefined && opts.filter !== null) {
    const s = exprText(opts.filter);
    if (s) parts.push(s);
  }
  if (typeof opts.where === "function") {
    const built = exprText(opts.where(cel.proxy()));
    if (built) parts.push(built);
  } else if (opts.where !== undefined && opts.where !== null) {
    const built = exprText(opts.where);
    if (built) parts.push(built);
  }
  if (parts.length === 0) return undefined;
  if (parts.length === 1) return parts[0];
  return parts.map((p) => `(${p})`).join(" && ");
}

function tokenizeCel(input) {
  const tokens = [];
  let i = 0;
  while (i < input.length) {
    const c = input[i];
    if (/\s/.test(c)) {
      i++;
    } else if (c === "(") {
      tokens.push({ kind: "lparen" });
      i++;
    } else if (c === ")") {
      tokens.push({ kind: "rparen" });
      i++;
    } else if (c === "[") {
      tokens.push({ kind: "lbracket" });
      i++;
    } else if (c === "]") {
      tokens.push({ kind: "rbracket" });
      i++;
    } else if (c === ",") {
      tokens.push({ kind: "comma" });
      i++;
    } else if (c === '"' || c === "'") {
      const quote = c;
      let s = "";
      i++;
      let closed = false;
      while (i < input.length) {
        const ch = input[i];
        if (ch === quote) {
          closed = true;
          i++;
          break;
        }
        if (ch === "\\") {
          const next = input[i + 1];
          if (next === '"' || next === "'" || next === "\\") {
            s += next;
            i += 2;
            continue;
          }
          throw new SyntaxError("CEL filter has an unsupported escape");
        }
        s += ch;
        i++;
      }
      if (!closed) throw new SyntaxError("CEL filter has an unterminated string");
      tokens.push({ kind: "str", value: s });
    } else if (/[0-9]/.test(c) || (c === "-" && i + 1 < input.length && /[0-9]/.test(input[i + 1]))) {
      const start = i;
      i++;
      while (i < input.length && (/[0-9.]/.test(input[i]))) i++;
      const n = Number(input.slice(start, i));
      if (!Number.isFinite(n)) throw new SyntaxError("CEL filter has an invalid number");
      tokens.push({ kind: "num", value: n });
    } else if (/[a-zA-Z_]/.test(c)) {
      const start = i;
      while (i < input.length && /[a-zA-Z0-9_.]/.test(input[i])) i++;
      tokens.push({ kind: "ident", value: input.slice(start, i) });
    } else {
      const two = input.slice(i, i + 2);
      if (two === "==" || two === "!=" || two === "<=" || two === ">=" || two === "&&" || two === "||") {
        tokens.push({ kind: "op", value: two });
        i += 2;
      } else if (c === "<" || c === ">" || c === "!") {
        tokens.push({ kind: "op", value: c });
        i++;
      } else {
        throw new SyntaxError(`CEL filter has unexpected character '${c}'`);
      }
    }
  }
  return tokens;
}

function parseCelAst(input) {
  const tokens = tokenizeCel(input);
  let pos = 0;
  const peek = (offset = 0) => tokens[pos + offset] || null;
  const next = () => tokens[pos++] || null;

  function parseOr() {
    let left = parseAnd();
    while (peek()?.kind === "op" && peek().value === "||") {
      next();
      left = { kind: "or", left, right: parseAnd() };
    }
    return left;
  }

  function parseAnd() {
    let left = parseUnary();
    while (peek()?.kind === "op" && peek().value === "&&") {
      next();
      left = { kind: "and", left, right: parseUnary() };
    }
    return left;
  }

  function parseUnary() {
    if (peek()?.kind === "op" && peek().value === "!") {
      next();
      return { kind: "not", expr: parseUnary() };
    }
    if (peek()?.kind === "lparen") {
      next();
      const inner = parseOr();
      if (next()?.kind !== "rparen") throw new SyntaxError("CEL filter missing ')'");
      return inner;
    }
    return parsePrimary();
  }

  function parseTerm() {
    const t = next();
    if (!t) throw new SyntaxError("CEL filter ended unexpectedly");
    if (t.kind === "str") return { kind: "lit", value: t.value };
    if (t.kind === "num") return { kind: "lit", value: t.value };
    if (t.kind === "ident") {
      if (t.value === "true") return { kind: "lit", value: true };
      if (t.value === "false") return { kind: "lit", value: false };
      if (t.value === "null") return { kind: "lit", value: null };
      if (t.value === "in") throw new SyntaxError("Unexpected keyword 'in' in CEL filter");
      if (t.value === "timestamp" && peek()?.kind === "lparen") {
        next();
        const arg = next();
        if (arg?.kind !== "str") throw new SyntaxError("timestamp() requires a string argument");
        if (next()?.kind !== "rparen") throw new SyntaxError("timestamp() missing ')'");
        const ms = Date.parse(arg.value);
        if (Number.isNaN(ms)) throw new SyntaxError(`invalid timestamp "${arg.value}"`);
        return { kind: "timestamp", ms, iso: new Date(ms).toISOString() };
      }
      return { kind: "field", path: t.value };
    }
    throw new SyntaxError("CEL filter expected a field or literal");
  }

  function parseList() {
    if (next()?.kind !== "lbracket") throw new SyntaxError("CEL filter expected '['");
    const items = [];
    if (peek()?.kind !== "rbracket") {
      while (true) {
        items.push(parseTerm());
        if (peek()?.kind === "comma") {
          next();
          if (peek()?.kind === "rbracket") break;
        } else if (peek()?.kind === "rbracket") {
          break;
        } else {
          throw new SyntaxError("CEL filter expected ',' or ']' in list literal");
        }
      }
    }
    if (next()?.kind !== "rbracket") throw new SyntaxError("CEL filter missing ']'");
    return items;
  }

  function parsePrimary() {
    const cur = peek();
    if (cur?.kind === "ident" && peek(1)?.kind === "lparen" && cur.value !== "timestamp") {
      if (cur.value === "has") {
        next();
        next();
        const arg = next();
        if (
          arg?.kind !== "ident" ||
          ["true", "false", "null", "in", "timestamp"].includes(arg.value)
        ) {
          throw new SyntaxError("has() requires a field path argument");
        }
        if (next()?.kind !== "rparen") throw new SyntaxError("has() missing ')'");
        return { kind: "has", path: arg.value };
      }
      const dot = cur.value.lastIndexOf(".");
      if (dot <= 0) {
        throw new SyntaxError(`Unsupported CEL filter function "${cur.value}"`);
      }
      const field = cur.value.slice(0, dot);
      const method = cur.value.slice(dot + 1);
      if (!["contains", "startsWith", "endsWith"].includes(method)) {
        throw new SyntaxError(`Unsupported CEL filter method "${method}"`);
      }
      next();
      next();
      const arg = parseTerm();
      if (next()?.kind !== "rparen") throw new SyntaxError(`${method}() missing ')'`);
      return { kind: "method", field, method, arg };
    }

    const left = parseTerm();
    if (peek()?.kind === "ident" && peek().value === "in") {
      next();
      if (peek()?.kind === "lbracket") {
        return { kind: "in_list", needle: left, list: parseList() };
      }
      const right = parseTerm();
      if (right.kind !== "field") {
        throw new SyntaxError("Right-hand side of 'in' must be a list literal or field path");
      }
      return { kind: "in_field", needle: left, field: right.path };
    }

    const op = next();
    if (op?.kind !== "op" || !["==", "!=", "<", "<=", ">", ">="].includes(op.value)) {
      throw new SyntaxError("CEL filter expected a comparison operator or 'in'");
    }
    const right = parseTerm();
    return { kind: "cmp", op: op.value, left, right };
  }

  const ast = parseOr();
  if (pos < tokens.length) throw new SyntaxError("CEL filter has trailing tokens");
  return ast;
}

function evalCelTerm(term, record) {
  if (term.kind === "field") return { value: getFieldValue(record, term.path), isTs: false };
  if (term.kind === "timestamp") return { value: term.ms, isTs: true, iso: term.iso };
  return { value: term.value, isTs: false };
}

function strictJsonMatch(a, b) {
  if (typeof a === "string" && typeof b === "string") return a === b;
  if (typeof a === "number" && typeof b === "number") return a === b;
  if (typeof a === "boolean" && typeof b === "boolean") return a === b;
  return false;
}

function evalCelTri(node, record) {
  if (node.kind === "or") {
    const l = evalCelTri(node.left, record);
    const r = evalCelTri(node.right, record);
    if (l === true || r === true) return true;
    if (l === false && r === false) return false;
    return null;
  }
  if (node.kind === "and") {
    const l = evalCelTri(node.left, record);
    const r = evalCelTri(node.right, record);
    if (l === false || r === false) return false;
    if (l === true && r === true) return true;
    return null;
  }
  if (node.kind === "not") {
    const v = evalCelTri(node.expr, record);
    return v === null ? null : !v;
  }
  if (node.kind === "has") {
    const v = getFieldValue(record, node.path);
    return v !== undefined && v !== null;
  }
  if (node.kind === "method") {
    const lv = getFieldValue(record, node.field);
    const r = evalCelTerm(node.arg, record);
    const rv = r.isTs ? r.iso : r.value;
    if (lv === undefined || lv === null || rv === undefined || rv === null) return null;
    if (node.method === "startsWith") {
      return typeof lv === "string" && typeof rv === "string" ? lv.startsWith(rv) : false;
    }
    if (node.method === "endsWith") {
      return typeof lv === "string" && typeof rv === "string" ? lv.endsWith(rv) : false;
    }
    if (node.method === "contains") {
      if (typeof lv === "string" && typeof rv === "string") return lv.includes(rv);
      if (Array.isArray(lv)) return lv.some((el) => strictJsonMatch(el, rv));
      return false;
    }
    return false;
  }
  if (node.kind === "in_list") {
    if (node.list.length === 0) return false;
    const isNeedleNullLit = node.needle.kind === "lit" && node.needle.value === null;
    if (isNeedleNullLit) {
      return node.list.some((item) => {
        if (item.kind === "lit" && item.value === null) return true;
        if (item.kind === "field") {
          const v = getFieldValue(record, item.path);
          return v === undefined || v === null;
        }
        return false;
      });
    }
    const l = evalCelTerm(node.needle, record);
    if (l.value === undefined || l.value === null) {
      const listHasNull = node.list.some((item) => item.kind === "lit" && item.value === null);
      return listHasNull ? true : null;
    }
    let hadUnknown = false;
    for (const item of node.list) {
      if (item.kind === "lit" && item.value === null) continue;
      const r = evalCelTerm(item, record);
      let lv = l.value;
      let rv = r.value;
      if (rv === undefined || rv === null) {
        hadUnknown = true;
        continue;
      }
      if (l.isTs && typeof rv === "string") {
        const ms = Date.parse(rv);
        rv = Number.isNaN(ms) ? undefined : ms;
      } else if (r.isTs && typeof lv === "string") {
        const ms = Date.parse(lv);
        lv = Number.isNaN(ms) ? undefined : ms;
      }
      if (lv === rv) return true;
      if (typeof lv === "boolean" && typeof rv === "number" && Number(lv) === rv) return true;
      if (typeof lv === "number" && typeof rv === "boolean" && lv === Number(rv)) return true;
    }
    return hadUnknown ? null : false;
  }
  if (node.kind === "in_field") {
    const haystack = getFieldValue(record, node.field);
    const l = evalCelTerm(node.needle, record);
    const needleVal = l.isTs ? l.iso : l.value;
    if (haystack === undefined || haystack === null || needleVal === undefined || needleVal === null) {
      return null;
    }
    if (Array.isArray(haystack)) {
      return haystack.some((el) => strictJsonMatch(el, needleVal));
    }
    if (typeof haystack === "object") {
      return typeof needleVal === "string" && Object.prototype.hasOwnProperty.call(haystack, needleVal);
    }
    return false;
  }
  if (node.kind === "cmp") {
    const leftIsNullLit = node.left.kind === "lit" && node.left.value === null;
    const rightIsNullLit = node.right.kind === "lit" && node.right.value === null;
    if (leftIsNullLit || rightIsNullLit) {
      const other = leftIsNullLit ? evalCelTerm(node.right, record).value : evalCelTerm(node.left, record).value;
      const isNull = other === null || other === undefined;
      if (node.op === "==") return isNull;
      if (node.op === "!=") return !isNull;
      return false;
    }
    const l = evalCelTerm(node.left, record);
    const r = evalCelTerm(node.right, record);
    let lv = l.value;
    let rv = r.value;
    if (lv === null || lv === undefined || rv === null || rv === undefined) return null;
    if (l.isTs && typeof rv === "string") {
      const ms = Date.parse(rv);
      rv = Number.isNaN(ms) ? undefined : ms;
    } else if (r.isTs && typeof lv === "string") {
      const ms = Date.parse(lv);
      lv = Number.isNaN(ms) ? undefined : ms;
    }
    if (lv === undefined || rv === undefined) return null;
    if (typeof lv === "boolean" && typeof rv === "number") lv = Number(lv);
    if (typeof lv === "number" && typeof rv === "boolean") rv = Number(rv);
    if (node.op === "==") return lv === rv;
    if (node.op === "!=") return lv !== rv;
    if (typeof lv !== typeof rv) return false;
    if (node.op === "<") return lv < rv;
    if (node.op === "<=") return lv <= rv;
    if (node.op === ">") return lv > rv;
    if (node.op === ">=") return lv >= rv;
  }
  return false;
}

function evalCelNode(node, record) {
  return evalCelTri(node, record) === true;
}

/**
 * Evaluates a Homestead AEP-160 CEL filter string (or `cel` expression) against
 * an in-memory record object. Matches `crates/core/src/filter.rs`.
 */
export function evaluateCel(filter, record) {
  const s = exprText(filter);
  if (!s) return true;
  return evalCelNode(parseCelAst(s), record);
}

function filterRecordsSimple(records, filter) {
  const s = exprText(filter);
  if (!s) return records;
  let ast;
  try {
    ast = parseCelAst(s);
  } catch (_) {
    return records; // Unsupported CEL syntax: return cached records unfiltered rather than dropping valid ones.
  }
  return records.filter((rec) => evalCelNode(ast, rec));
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

// ---- OAuth 2.1 + PKCE S256 helper (for external Client SDK apps) -----------

function base64UrlEncode(bytes) {
  let bin = "";
  for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
  const b64 = typeof btoa === "function"
    ? btoa(bin)
    : Buffer.from(bytes).toString("base64");
  return b64.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}

function randomBase64Url(numBytes = 32) {
  const bytes = new Uint8Array(numBytes);
  if (typeof globalThis.crypto !== "undefined" && globalThis.crypto?.getRandomValues) {
    globalThis.crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  return base64UrlEncode(bytes);
}

async function sha256Base64Url(input) {
  const data = new TextEncoder().encode(input);
  if (typeof globalThis.crypto === "undefined" || !globalThis.crypto?.subtle?.digest) {
    throw new Error("Web Crypto subtle.digest is required for OAuth PKCE S256");
  }
  const hash = await globalThis.crypto.subtle.digest("SHA-256", data);
  return base64UrlEncode(new Uint8Array(hash));
}

function createOAuthController(apiBase, authOpts, doFetch) {
  const storage =
    authOpts.storage !== undefined
      ? authOpts.storage
      : (typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null);
  const storageKey = authOpts.storageKey || `homestead_oauth_${apiBase}`;
  const loc = authOpts.location || globalThis.location;
  const hist = authOpts.history || globalThis.history;
  const clientName = authOpts.clientName || "Homestead App";
  const scope = authOpts.scope || "build";

  const readState = () => {
    if (!storage) return {};
    try {
      const raw = storage.getItem(storageKey);
      return raw ? JSON.parse(raw) : {};
    } catch (_) {
      return {};
    }
  };
  let state = readState();
  const saveState = (next) => {
    state = { ...state, ...next };
    if (storage) {
      try { storage.setItem(storageKey, JSON.stringify(state)); } catch (_) { /* ignore */ }
    }
  };
  const clearState = (keepClient = true) => {
    state = keepClient && state.clientId ? { clientId: state.clientId } : {};
    if (storage) {
      try {
        if (Object.keys(state).length === 0) storage.removeItem(storageKey);
        else storage.setItem(storageKey, JSON.stringify(state));
      } catch (_) { /* ignore */ }
    }
  };

  let refreshInFlight = null;

  const resolveRedirectUri = (override) => {
    if (override) return override;
    if (authOpts.redirectUri) return authOpts.redirectUri;
    if (loc && loc.origin) return `${loc.origin}${loc.pathname || "/"}`;
    throw new Error("OAuth signIn requires redirectUri");
  };

  async function ensureRegistered(redirectUri) {
    if (state.clientId && state.registeredRedirectUri === redirectUri) {
      return state.clientId;
    }
    const res = await doFetch(`${apiBase}/oauth/register`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        client_name: clientName,
        redirect_uris: [redirectUri],
      }),
    });
    const text = await res.text();
    const data = text ? JSON.parse(text) : {};
    if (!res.ok || !data.client_id) {
      throw new HomesteadError(
        res.status,
        data.error || "OAuth registration failed",
        data.error_description || text || "Failed to register OAuth client",
        data.error,
      );
    }
    saveState({ clientId: data.client_id, registeredRedirectUri: redirectUri });
    return data.client_id;
  }

  async function signIn(opts = {}) {
    const redirectUri = resolveRedirectUri(opts.redirectUri);
    const clientId = await ensureRegistered(redirectUri);
    const verifier = randomBase64Url(32);
    const challenge = await sha256Base64Url(verifier);
    const oauthState = randomBase64Url(16);
    saveState({ pendingVerifier: verifier, pendingState: oauthState, pendingRedirectUri: redirectUri });
    const params = new URLSearchParams({
      response_type: "code",
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: challenge,
      code_challenge_method: "S256",
      state: oauthState,
      scope,
    });
    const authorizeUrl = `${apiBase}/oauth/authorize?${params.toString()}`;
    if (opts.redirect !== false && loc && typeof loc.assign === "function") {
      loc.assign(authorizeUrl);
    }
    return { url: authorizeUrl, state: oauthState };
  }

  async function handleCallback(callbackUrl) {
    const rawUrl = callbackUrl || (loc && loc.href);
    if (!rawUrl) throw new Error("handleCallback requires a callback URL");
    const u = new URL(rawUrl);
    const err = u.searchParams.get("error");
    if (err) {
      throw new HomesteadError(400, err, u.searchParams.get("error_description") || err, err);
    }
    const code = u.searchParams.get("code");
    const returnedState = u.searchParams.get("state");
    if (!code) return null;
    if (state.pendingState && returnedState !== state.pendingState) {
      throw new HomesteadError(400, "OAuth state mismatch", "OAuth state parameter did not match", "invalid_state");
    }
    const redirectUri = state.pendingRedirectUri || resolveRedirectUri();
    const form = new URLSearchParams({
      grant_type: "authorization_code",
      code,
      client_id: state.clientId || "",
      redirect_uri: redirectUri,
      code_verifier: state.pendingVerifier || "",
    });
    const res = await doFetch(`${apiBase}/oauth/token`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: form.toString(),
    });
    const text = await res.text();
    const data = text ? JSON.parse(text) : {};
    if (!res.ok || !data.access_token) {
      throw new HomesteadError(
        res.status,
        data.error || "OAuth token exchange failed",
        data.error_description || text || "Could not exchange OAuth authorization code",
        data.error,
      );
    }
    const expiresAt = typeof data.expires_in === "number"
      ? Date.now() + data.expires_in * 1000
      : null;
    saveState({
      accessToken: data.access_token,
      refreshToken: data.refresh_token || state.refreshToken || null,
      expiresAt,
      pendingVerifier: null,
      pendingState: null,
      pendingRedirectUri: null,
    });
    if (!callbackUrl && hist && typeof hist.replaceState === "function" && loc) {
      u.searchParams.delete("code");
      u.searchParams.delete("state");
      const clean = `${u.pathname}${u.search}${u.hash}`;
      hist.replaceState(null, "", clean);
    }
    return data;
  }

  async function refresh() {
    if (!state.refreshToken) return null;
    if (refreshInFlight) return refreshInFlight;
    refreshInFlight = (async () => {
      try {
        const form = new URLSearchParams({
          grant_type: "refresh_token",
          refresh_token: state.refreshToken,
          client_id: state.clientId || "",
        });
        const res = await doFetch(`${apiBase}/oauth/token`, {
          method: "POST",
          headers: { "content-type": "application/x-www-form-urlencoded" },
          body: form.toString(),
        });
        const text = await res.text();
        const data = text ? JSON.parse(text) : {};
        if (!res.ok || !data.access_token) {
          clearState(true);
          return null;
        }
        const expiresAt = typeof data.expires_in === "number"
          ? Date.now() + data.expires_in * 1000
          : null;
        saveState({
          accessToken: data.access_token,
          refreshToken: data.refresh_token || state.refreshToken,
          expiresAt,
        });
        return data.access_token;
      } finally {
        refreshInFlight = null;
      }
    })();
    return refreshInFlight;
  }

  async function signOut() {
    const revoking = state.refreshToken || state.accessToken;
    clearState(true);
    if (revoking) {
      try {
        const form = new URLSearchParams({ token: revoking });
        await doFetch(`${apiBase}/oauth/revoke`, {
          method: "POST",
          headers: { "content-type": "application/x-www-form-urlencoded" },
          body: form.toString(),
        });
      } catch (_) { /* best effort */ }
    }
  }

  return {
    isSignedIn: () => Boolean(state.accessToken),
    token: () => state.accessToken || null,
    signIn,
    handleCallback,
    refresh,
    signOut,
  };
}

function resolveDefaultBrowserUrl(loc = globalThis.location) {
  if (!loc || typeof loc !== "object") return "";
  const origin = typeof loc.origin === "string" ? loc.origin.trim() : "";
  if (!origin || origin === "null" || !/^https?:\/\//i.test(origin)) return "";
  return hubOrigin(loc);
}

/**
 * Creates a standalone AEP-native Homestead client for hosted web apps,
 * external SPAs, scripts, CLIs, Node/Bun/Deno, or mobile apps.
 *
 * In a browser served by Homestead (`--public-dir` at `/` or a Blueprint app
 * origin), `url` may be omitted and defaults automatically via `hubOrigin(location)`.
 * Outside a browser (e.g. Node.js), pass an explicit `url` such as `'http://localhost:8787'`.
 */
export function createClient(options = {}) {
  const opts = options && typeof options === "object" ? options : {};
  const explicitUrl = typeof opts.url === "string" ? opts.url.trim() : "";
  const resolvedUrl = explicitUrl || resolveDefaultBrowserUrl(opts.location);
  if (!resolvedUrl) {
    throw new TypeError(
      "createClient requires a non-empty `url` outside a browser origin (e.g. 'http://localhost:8787')",
    );
  }
  const apiBase = resolvedUrl.replace(/\/+$/, "");
  const doFetch = opts.fetch || globalThis.fetch.bind(globalThis);
  const authController =
    opts.auth && opts.auth.mode === "oauth"
      ? createOAuthController(apiBase, opts.auth, doFetch)
      : null;
  let sessionToken = null;

  const offlineEnabled = opts.offline === true || Boolean(opts.offlineStore);
  const dbName = opts.offlineDbName || `homestead_client_${apiBase.replace(/[^a-zA-Z0-9]+/g, "_")}`;
  const offlineStore = offlineEnabled
    ? (opts.offlineStore ||
        (typeof globalThis.indexedDB !== "undefined"
          ? createIndexedDbOfflineStore(dbName)
          : createMemoryOfflineStore()))
    : null;

  const { client } = buildClientCore({
    apiBase,
    hub: apiBase,
    app: opts.app || null,
    isSandbox: false,
    shareId: null,
    doFetch,
    getToken: async () => {
      if (sessionToken) return sessionToken;
      if (typeof opts.token === "function") return await opts.token();
      if (typeof opts.token === "string" && opts.token) return opts.token;
      if (authController) return authController.token();
      return null;
    },
    getTokenSync: () => {
      if (sessionToken) return sessionToken;
      if (typeof opts.token === "string" && opts.token) return opts.token;
      if (authController) return authController.token() || "";
      return "";
    },
    setSessionToken: (tok) => {
      sessionToken = tok ? String(tok) : null;
    },
    onUnauthorized: async () => {
      if (authController) {
        const refreshed = await authController.refresh();
        if (refreshed) return { retry: true };
      }
      return { retry: false };
    },
    offlineEnabled,
    offlineStore,
    customFetchProvided: Boolean(opts.fetch),
    registerSw: false,
    authController,
  });

  return client;
}

/**
 * Connects a bundled app page (or guest share page) to its Homestead.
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

  const { client, ensureOfflineReady } = buildClientCore({
    apiBase: "",
    hub,
    app,
    isSandbox,
    shareId,
    doFetch,
    getToken: async () => token,
    getTokenSync: () => token,
    onUnauthorized: async () => {
      await signIn();
      return { retry: false };
    },
    offlineEnabled,
    offlineStore,
    customFetchProvided: Boolean(options.fetch),
    registerSw: true,
    authController: null,
  });

  await ensureOfflineReady();

  if (options.nav !== false && typeof globalThis.document !== "undefined" && globalThis.document && globalThis.document.body) {
    ensurePwaHead(globalThis.document);
    mountHomeBar(globalThis.document, hub, doFetch, storage, token, loc, offlineEnabled ? client.offline : null);
  }
  return client;
}

function buildClientCore({
  apiBase,
  hub,
  app,
  isSandbox,
  shareId,
  doFetch,
  getToken,
  getTokenSync,
  setSessionToken,
  onUnauthorized,
  offlineEnabled,
  offlineStore,
  customFetchProvided,
  registerSw,
  authController,
}) {
  const apiUrl = (path) => `${apiBase}/v1/${path}`;

  const isBrowserOffline = () =>
    !customFetchProvided &&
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
  let offlineInitPromise = null;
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

  function ensureOfflineReady() {
    if (!offlineEnabled || !offlineStore) return Promise.resolve();
    if (!offlineInitPromise) {
      offlineInitPromise = (async () => {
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
      })();
    }
    return offlineInitPromise;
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
    if (offlineEnabled) await ensureOfflineReady();
    if (!extraInit.forceNetwork && offlineEnabled && isBrowserOffline()) {
      setOnline(false);
      throw new TypeError("Offline");
    }
    const buildInit = async () => {
      const tok = await getToken();
      const headers = { ...extraHeaders };
      if (tok) {
        headers.authorization = `Bearer ${tok}`;
      } else if (method !== "GET" && method !== "HEAD") {
        headers["x-homestead-request"] = "1";
      }
      let payload;
      if (body instanceof Blob || (typeof ArrayBuffer !== "undefined" && body instanceof ArrayBuffer)) {
        payload = body;
      } else if (body !== undefined) {
        headers["content-type"] = method === "PATCH" ? "application/merge-patch+json" : "application/json";
        payload = JSON.stringify(body);
      }
      const init = { method, headers, body: payload };
      if (extraInit && extraInit.signal) init.signal = extraInit.signal;
      return init;
    };
    let res;
    try {
      res = await doFetch(apiUrl(path), await buildInit());
    } catch (err) {
      if (isNetworkError(err)) {
        setOnline(false);
      }
      throw err;
    }
    setOnline(true);
    if (res.status === 401 && !extraInit._retriedAuth && typeof onUnauthorized === "function") {
      const outcome = await onUnauthorized();
      if (outcome && outcome.retry) {
        return requestRaw(method, path, body, extraHeaders, { ...extraInit, _retriedAuth: true });
      }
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

  const normalizeExpand = (expand) => {
    if (!expand) return undefined;
    if (Array.isArray(expand)) {
      const joined = expand.map((s) => String(s).trim()).filter(Boolean).join(",");
      return joined || undefined;
    }
    if (typeof expand === "string") {
      const trimmed = expand.trim();
      return trimmed || undefined;
    }
    return undefined;
  };

  async function cacheIncluded(included) {
    if (!offlineEnabled || !offlineStore || !included || typeof included !== "object") return;
    for (const [key, val] of Object.entries(included)) {
      if (!val || typeof val !== "object") continue;
      const slash = key.indexOf("/");
      if (slash <= 0) continue;
      const coll = key.slice(0, slash);
      if (coll === "blobs" || !val.path) continue;
      await offlineStore.putRecord(coll, val);
    }
  }

  async function hydrateIncludedFromCache(records, expand) {
    const raw = normalizeExpand(expand);
    if (!raw || !offlineStore || !Array.isArray(records) || records.length === 0) {
      return {};
    }
    const clauses = raw.split(",").map((s) => s.trim()).filter(Boolean);
    const included = {};
    const seen = new Set();
    const resolveTarget = async (candidate) => {
      if (typeof candidate !== "string") return null;
      const slash = candidate.indexOf("/");
      if (slash <= 0 || candidate.indexOf("/", slash + 1) !== -1) return null;
      if (Object.prototype.hasOwnProperty.call(included, candidate)) {
        return included[candidate];
      }
      if (seen.has(candidate)) return null;
      seen.add(candidate);
      if (candidate.startsWith("blobs/")) return null;
      const coll = candidate.slice(0, slash);
      let rec = await offlineStore.getRecord(candidate);
      if (rec && cachedOutbox.some((m) => m.path === candidate)) {
        const overlaid = applyOutboxToCollection(coll, [rec]);
        rec = overlaid.length > 0 ? overlaid[0] : null;
      } else if (!rec && cachedOutbox.some((m) => m.op === "create" && m.path === candidate)) {
        const overlaid = applyOutboxToCollection(coll, []);
        rec = overlaid.find((r) => r.path === candidate) || null;
      }
      if (rec) {
        included[candidate] = rec;
      }
      return rec;
    };
    const walkVal = async (val, segments, nextIdx, hops) => {
      if (typeof val === "string") {
        if (hops >= 2) return;
        const target = await resolveTarget(val);
        if (target && nextIdx < segments.length) {
          await walkObj(target, segments, nextIdx, hops + 1);
        }
      } else if (Array.isArray(val)) {
        for (const item of val) {
          await walkVal(item, segments, nextIdx, hops);
        }
      } else if (val && typeof val === "object" && nextIdx < segments.length) {
        await walkObj(val, segments, nextIdx, hops);
      }
    };
    const walkObj = async (obj, segments, segIdx, hops) => {
      if (!obj || typeof obj !== "object" || segIdx >= segments.length) return;
      const fieldVal = obj[segments[segIdx]];
      if (fieldVal !== undefined && fieldVal !== null) {
        await walkVal(fieldVal, segments, segIdx + 1, hops);
      }
    };
    for (const clause of clauses) {
      if (clause.startsWith("links:")) continue;
      const segments = clause.split(".").filter(Boolean);
      if (segments.length === 0) continue;
      for (const rec of records) {
        await walkObj(rec, segments, 0, 0);
      }
    }
    return included;
  }

  const query = (opts = {}) => {
    const q = new URLSearchParams();
    const pick = (snake, camel) => opts[snake] ?? opts[camel];
    const add = (k, v) => { if (v !== undefined && v !== null) q.set(k, String(v)); };
    const resolvedFilter = resolveFilterOption(opts);
    add("filter", resolvedFilter);
    add("order_by", pick("order_by", "orderBy"));
    add("max_page_size", pick("max_page_size", "maxPageSize") ?? opts.pageSize);
    add("page_token", pick("page_token", "pageToken"));
    add("show_deleted", pick("show_deleted", "showDeleted"));
    add("search", opts.search);
    add("search_mode", pick("search_mode", "searchMode"));
    add("expand", normalizeExpand(opts.expand));
    const s = q.toString();
    return s ? `?${s}` : "";
  };

  async function listFromCache(collection, opts = {}) {
    await ensureOfflineReady();
    const resolvedFilter = resolveFilterOption(opts);
    const qKey = `query:${collection}:${query(opts)}`;
    const synced = await isCollectionSynced(collection);
    const hasPending = pendingPathsForCollection(collection).size > 0;
    const cachedQuery = await offlineStore.getMeta(qKey);
    if (!synced && !hasPending && !cachedQuery) {
      return null;
    }
    let records;
    if (resolvedFilter && cachedQuery && Array.isArray(cachedQuery.results)) {
      records = applyOutboxToCollection(collection, cachedQuery.results);
      records = filterRecordsSimple(records, resolvedFilter);
    } else {
      const stored = await offlineStore.listRecords(collection);
      records = applyOutboxToCollection(collection, stored);
      if (resolvedFilter) records = filterRecordsSimple(records, resolvedFilter);
    }
    records = sortRecords(records, opts.order_by ?? opts.orderBy);
    const maxPage = opts.max_page_size ?? opts.maxPageSize ?? opts.pageSize;
    if (typeof maxPage === "number" && maxPage > 0 && records.length > maxPage) {
      records = records.slice(0, maxPage);
    }
    if (typeof opts.limit === "number" && opts.limit >= 0 && records.length > opts.limit) {
      records = records.slice(0, opts.limit);
    }
    return records;
  }

  async function listRecords(collection, opts = {}) {
    const endpoint = resolveCollectionEndpoint(collection, opts.parent);
    const collKey = collectionKeyFromEndpoint(endpoint);
    const resolvedFilter = resolveFilterOption(opts);
    const qs = query(opts);
    try {
      const page = await request("GET", `${endpoint}${qs}`);
      if (offlineEnabled && offlineStore && page && Array.isArray(page.results)) {
        const isFullUnfiltered =
          !opts.parent &&
          !resolvedFilter &&
          !opts.search &&
          !(opts.page_token ?? opts.pageToken) &&
          !page.next_page_token;
        await offlineStore.putRecords(
          collKey,
          page.results,
          isFullUnfiltered,
          pendingPathsForCollection(collKey),
        );
        if (page.included) {
          await cacheIncluded(page.included);
        }
        await markCollectionSynced(collKey);
        if (resolvedFilter || opts.search || opts.parent) {
          await offlineStore.setMeta(`query:${endpoint}:${qs}`, page);
        }
        if (cachedOutbox.length > 0) {
          const merged = applyOutboxToCollection(collKey, page.results);
          const filtered = resolvedFilter ? filterRecordsSimple(merged, resolvedFilter) : merged;
          return {
            ...page,
            results: sortRecords(filtered, opts.order_by ?? opts.orderBy),
          };
        }
      }
      return page;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await listFromCache(collKey, opts);
        if (cached !== null) {
          const out = { results: cached };
          if (normalizeExpand(opts.expand)) {
            out.included = await hydrateIncludedFromCache(cached, opts.expand);
          }
          return out;
        }
      }
      throw err;
    }
  }

  async function listAll(collection, opts = {}) {
    const endpoint = resolveCollectionEndpoint(collection, opts.parent);
    const collKey = collectionKeyFromEndpoint(endpoint);
    const resolvedFilter = resolveFilterOption(opts);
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
        const page = await request("GET", `${endpoint}${query(pageOpts)}`);
        const batch = page && Array.isArray(page.results) ? page.results : [];
        if (page && page.included) {
          await cacheIncluded(page.included);
        }
        results.push(...batch);
        if (results.length >= limit) {
          const trimmed = results.slice(0, limit);
          if (offlineEnabled && offlineStore) {
            await offlineStore.putRecords(collKey, trimmed, false);
            await markCollectionSynced(collKey);
          }
          return trimmed;
        }
        const next = page && page.next_page_token;
        if (!next || next === pageToken) break;
        pageToken = next;
      }
      if (offlineEnabled && offlineStore) {
        const isFullUnfiltered =
          !opts.parent &&
          !resolvedFilter &&
          !opts.search &&
          !(opts.page_token ?? opts.pageToken);
        await offlineStore.putRecords(
          collKey,
          results,
          isFullUnfiltered,
          pendingPathsForCollection(collKey),
        );
        await markCollectionSynced(collKey);
        if (resolvedFilter || opts.search || opts.parent) {
          await offlineStore.setMeta(`query:${endpoint}:${query(opts)}`, { results });
        }
        if (cachedOutbox.length > 0) {
          const merged = applyOutboxToCollection(collKey, results);
          const filtered = resolvedFilter ? filterRecordsSimple(merged, resolvedFilter) : merged;
          return sortRecords(filtered, opts.order_by ?? opts.orderBy).slice(0, limit);
        }
      }
      return results;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        const cached = await listFromCache(collKey, { ...opts, limit });
        if (cached !== null) return cached;
      }
      throw err;
    }
  }

  async function* iterateRecords(collection, opts = {}) {
    const limit = opts.limit === undefined ? Infinity : opts.limit;
    if (limit <= 0) return;
    let yielded = 0;
    let pageToken = opts.page_token ?? opts.pageToken;
    while (yielded < limit) {
      const pageOpts = { ...opts };
      delete pageOpts.limit;
      delete pageOpts.pageToken;
      if (pageToken !== undefined && pageToken !== null) {
        pageOpts.page_token = pageToken;
      } else {
        delete pageOpts.page_token;
      }
      const page = await listRecords(collection, pageOpts);
      const batch = page && Array.isArray(page.results) ? page.results : [];
      for (const rec of batch) {
        yield rec;
        yielded += 1;
        if (yielded >= limit) return;
      }
      const next = page && page.next_page_token;
      if (!next || next === pageToken) return;
      pageToken = next;
    }
  }

  async function batchGetRecords(collection, paths, opts = {}) {
    const endpoint = resolveCollectionEndpoint(collection, opts && opts.parent);
    const collKey = collectionKeyFromEndpoint(endpoint);
    const expandStr = normalizeExpand(opts && opts.expand);
    if (!Array.isArray(paths) || paths.length === 0) {
      return expandStr ? { results: [], included: {} } : [];
    }
    const normalized = paths.map((p) => (p.includes("/") ? p : `${endpoint}/${p}`));
    const payload = expandStr ? { paths: normalized, expand: expandStr } : { paths: normalized };
    try {
      const res = await request("POST", `${endpoint}:batchGet`, payload);
      const list = res && Array.isArray(res.results) ? res.results : [];
      if (offlineEnabled && offlineStore && list.length > 0) {
        await offlineStore.putRecords(collKey, list, false);
      }
      if (res && res.included) {
        await cacheIncluded(res.included);
      }
      if (expandStr) {
        const out = { results: list, included: (res && res.included) || {} };
        if (res && res.links) out.links = res.links;
        return out;
      }
      return list;
    } catch (err) {
      if (offlineEnabled && offlineStore && isNetworkError(err)) {
        await ensureOfflineReady();
        const out = [];
        for (const p of normalized) {
          const cached = await offlineStore.getRecord(p);
          if (!cached) throw err;
          out.push(cached);
        }
        if (expandStr) {
          const included = await hydrateIncludedFromCache(out, expandStr);
          return { results: out, included };
        }
        return out;
      }
      throw err;
    }
  }

  async function getRecord(path, opts = {}) {
    const expandStr = normalizeExpand(opts && opts.expand);
    if (expandStr) {
      const collEndpoint = collectionEndpointFromPath(path);
      if (!collEndpoint) {
        throw new HomesteadError(400, "Invalid argument", `invalid resource path "${path}"`);
      }
      const res = await batchGetRecords(collEndpoint, [path], { expand: expandStr });
      if (!res.results || res.results.length === 0) {
        throw new HomesteadError(404, "Not found", `${path} not found`);
      }
      const out = { record: res.results[0], included: res.included || {} };
      if (res.links) out.links = res.links;
      return out;
    }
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
    const endpoint = resolveCollectionEndpoint(collection, opts && opts.parent);
    const collKey = collectionKeyFromEndpoint(endpoint);
    const idParam = opts.id ? `?id=${encodeURIComponent(opts.id)}` : "";
    try {
      const created = await request("POST", `${endpoint}${idParam}`, body);
      if (isOperation(created)) {
        const finalRes = await maybeWaitOperation(created, opts);
        if (!isOperation(finalRes) && offlineEnabled && offlineStore && finalRes && finalRes.path) {
          await offlineStore.putRecord(collKey, finalRes);
        }
        return finalRes;
      }
      if (offlineEnabled && offlineStore && created && created.path) {
        await offlineStore.putRecord(collKey, created);
      }
      return created;
    } catch (err) {
      if (offlineEnabled && isNetworkError(err)) {
        return await enqueueCreate(endpoint, body, opts);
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
      if (isOperation(updated)) {
        const finalRes = await maybeWaitOperation(updated, opts);
        if (!isOperation(finalRes) && offlineEnabled && offlineStore && finalRes && finalRes.path) {
          await offlineStore.putRecord(collectionFromPath(finalRes.path), finalRes);
        }
        return finalRes;
      }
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

  async function deleteRecord(path, opts = {}) {
    if (offlineEnabled) await ensureOfflineReady();
    if (offlineEnabled && cachedOutbox.some((m) => m.op === "create" && m.path === path)) {
      return await enqueueDelete(path);
    }
    try {
      const hdrs = opts && opts.etag ? { "if-match": opts.etag } : {};
      const forceQs = opts && opts.force ? "?force=true" : "";
      const res = await request("DELETE", `${path}${forceQs}`, undefined, hdrs);
      if (isOperation(res)) {
        const finalRes = await maybeWaitOperation(res, opts);
        if (!isOperation(finalRes) && offlineEnabled && offlineStore) {
          await offlineStore.deleteRecord(path);
        }
        return finalRes;
      }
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

  async function undeleteRecord(path, opts = {}) {
    try {
      const hdrs = opts && opts.etag ? { "if-match": opts.etag } : {};
      const restored = await request("POST", `${path}:undelete`, undefined, hdrs);
      if (isOperation(restored)) {
        const finalRes = await maybeWaitOperation(restored, opts);
        if (!isOperation(finalRes) && offlineEnabled && offlineStore && finalRes && finalRes.path) {
          await offlineStore.putRecord(collectionFromPath(finalRes.path), finalRes);
        }
        return finalRes;
      }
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

  /**
   * Optimistic concurrency read-modify-write helper (AEP-134 JSON Merge Patch +
   * AEP-154 `If-Match` ETag precondition). Automatically retries on HTTP 412.
   */
  async function mutateRecord(path, updater, opts = {}) {
    const maxRetries = typeof opts.maxRetries === "number" && opts.maxRetries >= 0 ? opts.maxRetries : 3;
    for (let attempt = 0; attempt <= maxRetries; attempt++) {
      const current = await getRecord(path);
      const patch = await updater(current);
      if (patch === null || patch === undefined) {
        return current;
      }
      try {
        return await updateRecord(path, patch, { etag: current.etag });
      } catch (err) {
        if (err instanceof HomesteadError && err.status === 412 && attempt < maxRetries) {
          continue;
        }
        throw err;
      }
    }
    throw new HomesteadError(412, "Precondition failed", "mutate exceeded maxRetries");
  }

  function buildSearchParams(q, opts = {}) {
    const params = new URLSearchParams();
    if (typeof q === "string") params.set("q", q);
    const colls = opts.collections || opts.collection;
    if (Array.isArray(colls) && colls.length > 0) {
      params.set("collection", colls.join(","));
    } else if (typeof colls === "string" && colls.trim()) {
      params.set("collection", colls.trim());
    }
    const maxPage = opts.max_page_size ?? opts.maxPageSize ?? opts.limit;
    if (typeof maxPage === "number" && maxPage > 0) {
      params.set("max_page_size", String(maxPage));
    }
    if (typeof opts.filter === "string" && opts.filter.trim()) {
      params.set("filter", opts.filter.trim());
    }
    const mode = opts.mode ?? opts.search_mode ?? opts.searchMode;
    if (typeof mode === "string" && mode.trim()) {
      params.set("mode", mode.trim());
    }
    if (Array.isArray(opts.fields) && opts.fields.length > 0) {
      params.set("fields", opts.fields.join(","));
    } else if (typeof opts.fields === "string" && opts.fields.trim()) {
      params.set("fields", opts.fields.trim());
    }
    if (opts.recency_boost === true || opts.recencyBoost === true) {
      params.set("recency_boost", "true");
    }
    return params;
  }

  async function searchRecordsDetailed(q, opts = {}) {
    const params = buildSearchParams(q, opts);
    const res = await request("GET", `search?${params.toString()}`);
    return {
      results: res && Array.isArray(res.results) ? res.results : [],
      mode_used: res && typeof res.mode_used === "string" ? res.mode_used : "fts",
    };
  }

  async function searchRecords(q, opts = {}) {
    const res = await searchRecordsDetailed(q, opts);
    return res.results;
  }

  async function reindexSearch(opts = {}) {
    const body = {};
    if (typeof opts.collection === "string" && opts.collection.trim()) {
      body.collection = opts.collection.trim();
    }
    if (opts.force === true) {
      body.force = true;
    }
    return request("POST", "search:reindex", body);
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
    const requestedTransport = opts.transport || "auto";
    const filterStr =
      opts.filter !== undefined && opts.filter !== null
        ? exprText(typeof opts.filter === "function" ? opts.filter(cel.proxy()) : opts.filter).trim()
        : "";
    const parentPrefix =
      typeof opts.parent === "string" ? opts.parent.replace(/^\/+|\/+$/g, "") : "";
    const collectionList = Array.isArray(collection)
      ? collection.map((c) => String(c).trim()).filter(Boolean)
      : collection && collection !== "*"
        ? [String(collection).trim()]
        : [];
    const observer = { collection, parent: parentPrefix || undefined, onChange };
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
      if (parentPrefix && !parentPrefix.includes("-")) {
        const p = (change && (change.parent || (change.record && change.record.parent))) || "";
        if (p !== parentPrefix && !String(p).startsWith(`${parentPrefix}/`)) {
          return false;
        }
      }
      if (collectionList.length === 0) return true;
      const coll =
        change && typeof change.collection === "string"
          ? change.collection
          : change && typeof change.path === "string"
            ? collectionFromPath(change.path)
            : "";
      return Boolean(coll && collectionList.includes(coll));
    };

    const deliverChange = async (change) => {
      if (stopped || controller.signal.aborted) return;
      if (offlineEnabled && offlineStore && change && change.path) {
        if (!cachedOutbox.some((m) => m.path === change.path)) {
          if (change.op === "remove") {
            offlineStore.deleteRecord(change.path).catch(() => {});
          } else if (change.record) {
            const coll = change.collection || collectionFromPath(change.path);
            if (coll && coll !== "operations") {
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
      let useSse = requestedTransport !== "poll";

      while (!stopped && !controller.signal.aborted) {
        if (typeof document !== "undefined" && document.hidden) {
          await waitForVisible();
          if (stopped || controller.signal.aborted) break;
        }
        try {
          if (useSse) {
            const q = new URLSearchParams();
            if (collectionList.length > 0) q.set("collections", collectionList.join(","));
            if (parentPrefix && !parentPrefix.includes("-")) q.set("parent", parentPrefix);
            if (filterStr) q.set("filter", filterStr);
            if (cursor !== null) q.set("since", cursor);
            const qs = q.toString();
            const hdrs = { accept: "text/event-stream" };
            if (cursor !== null) hdrs["last-event-id"] = cursor;

            let res;
            try {
              res = await requestRaw(
                "GET",
                `changes:stream${qs ? `?${qs}` : ""}`,
                undefined,
                hdrs,
                { signal: controller.signal },
              );
            } catch (sseErr) {
              if (
                requestedTransport === "auto" &&
                sseErr instanceof HomesteadError &&
                (sseErr.status === 404 || sseErr.status === 405 || sseErr.status === 501)
              ) {
                useSse = false;
                continue;
              }
              throw sseErr;
            }
            if (stopped || controller.signal.aborted) break;
            const ct = (res.headers && res.headers.get("content-type")) || "";
            if (!ct.toLowerCase().includes("text/event-stream") || !res.body || typeof res.body.getReader !== "function") {
              if (requestedTransport === "auto") {
                useSse = false;
                continue;
              }
              throw new HomesteadError(500, "Invalid stream response", "Expected text/event-stream response", "invalid_stream");
            }

            let eventName = "";
            let eventId = "";
            let dataLines = [];
            let lineBuf = "";
            let pendingCr = false;

            const dispatchFrame = async () => {
              if (dataLines.length === 0 && !eventName && !eventId) return;
              const evt = eventName || "message";
              const idStr = eventId;
              const rawData = dataLines.join("\n");
              eventName = "";
              eventId = "";
              dataLines = [];
              if (!rawData) return;
              let parsed;
              try {
                parsed = JSON.parse(rawData);
              } catch (_) {
                return;
              }
              if (evt === "ready") {
                const readyCursor = parsed && parsed.cursor !== undefined ? String(parsed.cursor) : idStr;
                if (readyCursor) cursor = readyCursor;
                backoff = initialBackoffMs;
                if (offlineEnabled && cachedOutbox.length > 0) {
                  syncOutbox().catch(() => {});
                }
                if (typeof opts.onReady === "function") {
                  try { opts.onReady({ cursor }); } catch (_) { /* ignore */ }
                }
              } else if (evt === "upsert" || evt === "remove") {
                const nextCur = idStr || (parsed && parsed.cursor !== undefined ? String(parsed.cursor) : "");
                if (nextCur) cursor = nextCur;
                backoff = initialBackoffMs;
                await deliverChange(parsed);
              } else if (evt === "error") {
                const status = parsed && typeof parsed.status === "number" ? parsed.status : 500;
                const code = (parsed && parsed.code) || "stream_error";
                const detail = (parsed && (parsed.detail || parsed.message)) || "Stream error";
                throw new HomesteadError(status, code, detail, code);
              }
            };

            const processLine = async (line) => {
              if (line === "") {
                await dispatchFrame();
                return;
              }
              if (line.startsWith(":")) return;
              const colon = line.indexOf(":");
              const field = colon === -1 ? line : line.slice(0, colon);
              let val = colon === -1 ? "" : line.slice(colon + 1);
              if (val.startsWith(" ")) val = val.slice(1);
              if (field === "event") eventName = val;
              else if (field === "id") eventId = val;
              else if (field === "data") dataLines.push(val);
            };

            const reader = res.body.getReader();
            const decoder = new TextDecoder("utf-8");
            try {
              while (!stopped && !controller.signal.aborted) {
                const { value, done } = await reader.read();
                if (done) {
                  const tail = decoder.decode();
                  if (tail) lineBuf += tail;
                  if (pendingCr) {
                    await processLine(lineBuf);
                    lineBuf = "";
                    pendingCr = false;
                  }
                  if (lineBuf.length > 0) {
                    await processLine(lineBuf);
                    lineBuf = "";
                  }
                  await dispatchFrame();
                  break;
                }
                let text = decoder.decode(value, { stream: true });
                if (pendingCr) {
                  pendingCr = false;
                  if (text.startsWith("\n")) {
                    text = text.slice(1);
                  }
                  await processLine(lineBuf);
                  lineBuf = "";
                }
                let start = 0;
                for (let i = 0; i < text.length; i += 1) {
                  const ch = text[i];
                  if (ch === "\n") {
                    lineBuf += text.slice(start, i);
                    await processLine(lineBuf);
                    lineBuf = "";
                    start = i + 1;
                  } else if (ch === "\r") {
                    lineBuf += text.slice(start, i);
                    if (i + 1 < text.length) {
                      if (text[i + 1] === "\n") i += 1;
                      await processLine(lineBuf);
                      lineBuf = "";
                      start = i + 1;
                    } else {
                      pendingCr = true;
                      start = i + 1;
                    }
                  }
                }
                if (start < text.length) {
                  lineBuf += text.slice(start);
                }
              }
            } finally {
              try { reader.releaseLock(); } catch (_) { /* ignore */ }
            }

            if (stopped || controller.signal.aborted) break;
            // Clean EOF (e.g., server restart or proxy timeout): reconnect with Last-Event-ID.
            await sleep(backoff);
            backoff = Math.min(backoff * 2, maxBackoffMs);
            continue;
          }

          // Long-poll fallback (`GET /v1/changes`)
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
            if (typeof opts.onReady === "function") {
              try { opts.onReady({ cursor }); } catch (_) { /* ignore */ }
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
            await deliverChange(change);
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
  const operationPath = (pathOrOp) => {
    const raw = typeof pathOrOp === "string" ? pathOrOp : pathOrOp && pathOrOp.path;
    if (!raw || typeof raw !== "string") {
      throw new HomesteadError(400, "Invalid argument", "operation path is required");
    }
    return raw.startsWith("operations/") ? raw : `operations/${raw}`;
  };
  const proposalPath = (pathOrProp) => {
    const raw = typeof pathOrProp === "string" ? pathOrProp : pathOrProp && pathOrProp.path;
    if (!raw || typeof raw !== "string") {
      throw new HomesteadError(400, "Invalid argument", "proposal path is required");
    }
    return raw.startsWith("proposals/") ? raw : `proposals/${raw}`;
  };

  async function waitOperation(pathOrOp, opts = {}) {
    const path = operationPath(pathOrOp);
    const timeoutMs = typeof opts.timeoutMs === "number" && opts.timeoutMs > 0 ? opts.timeoutMs : 5 * 60 * 1000;
    const pollIntervalMs = typeof opts.pollIntervalMs === "number" && opts.pollIntervalMs >= 10 ? opts.pollIntervalMs : 500;
    const signal = opts.signal;
    const deadline = Date.now() + timeoutMs;

    const checkAbort = () => {
      if (signal && signal.aborted) {
        const err = signal.reason instanceof Error ? signal.reason : Object.assign(new Error("Aborted"), { name: "AbortError" });
        throw err;
      }
    };

    checkAbort();
    let current = await request("GET", path);
    if (current && current.done) {
      return current;
    }

    while (Date.now() < deadline) {
      checkAbort();
      const remaining = deadline - Date.now();
      const sleepMs = Math.min(pollIntervalMs, Math.max(remaining, 1));
      await new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          if (signal) signal.removeEventListener("abort", onAbort);
          resolve();
        }, sleepMs);
        const onAbort = () => {
          clearTimeout(timer);
          reject(signal.reason instanceof Error ? signal.reason : Object.assign(new Error("Aborted"), { name: "AbortError" }));
        };
        if (signal) {
          if (signal.aborted) {
            clearTimeout(timer);
            onAbort();
          } else {
            signal.addEventListener("abort", onAbort, { once: true });
          }
        }
      });
      checkAbort();
      current = await request("GET", path);
      if (current && current.done) {
        return current;
      }
    }
    throw new HomesteadError(408, "Operation timed out", `${path} did not complete within ${timeoutMs}ms`);
  }

  async function maybeWaitOperation(res, opts = {}) {
    if (!isOperation(res) || !opts || !opts.wait) {
      return res;
    }
    const doneOp = await waitOperation(res.path, opts);
    if (doneOp && doneOp.error) {
      throw new HomesteadError(
        doneOp.error.status || 403,
        doneOp.error.title || "Operation failed",
        doneOp.error.detail || "operation failed",
        doneOp.error.code,
      );
    }
    return doneOp.response;
  }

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
    registerSw &&
    offlineEnabled &&
    !isSandbox &&
    typeof globalThis.navigator !== "undefined" &&
    globalThis.navigator &&
    "serviceWorker" in globalThis.navigator &&
    typeof globalThis.navigator.serviceWorker?.register === "function"
  ) {
    globalThis.navigator.serviceWorker.register("/sw.js").catch(() => {});
  }

  const normalizeCollPath = (coll, pathOrId) =>
    pathOrId.includes("/") ? pathOrId : `${coll}/${pathOrId}`;

  const blobQuery = (opts = {}, includeToken = false) => {
    const parts = [];
    if (includeToken) {
      parts.push(`access_token=${encodeURIComponent(getTokenSync())}`);
    }
    if (opts && opts.variant) {
      parts.push(`variant=${encodeURIComponent(String(opts.variant))}`);
    }
    if (opts && opts.format) {
      parts.push(`format=${encodeURIComponent(String(opts.format))}`);
    }
    return parts.length > 0 ? `?${parts.join("&")}` : "";
  };

  const collectionHandle = (name, handleOpts = {}) => {
    const parent =
      handleOpts && typeof handleOpts.parent === "string"
        ? handleOpts.parent.replace(/^\/+|\/+$/g, "")
        : undefined;
    const endpoint = resolveCollectionEndpoint(name, parent);
    const collKey = collectionKeyFromEndpoint(endpoint);
    const withParent = (opts) => (parent ? { parent, ...(opts || {}) } : opts);
    return {
      name: collKey,
      ...(parent ? { parent } : {}),
      list: (opts) => listRecords(name, withParent(opts)),
      listAll: (opts) => listAll(name, withParent(opts)),
      iterate: (opts) => iterateRecords(name, withParent(opts)),
      get: (pathOrId, opts) => getRecord(normalizeCollPath(endpoint, pathOrId), opts),
      batchGet: (paths, opts) => batchGetRecords(name, paths, withParent(opts)),
      create: (body, opts) => createRecord(name, body, withParent(opts)),
      update: (pathOrId, patch, opts) => updateRecord(normalizeCollPath(endpoint, pathOrId), patch, opts),
      mutate: (pathOrId, updater, opts) => mutateRecord(normalizeCollPath(endpoint, pathOrId), updater, opts),
      delete: (pathOrId, opts) => deleteRecord(normalizeCollPath(endpoint, pathOrId), opts),
      undelete: (pathOrId, opts) => undeleteRecord(normalizeCollPath(endpoint, pathOrId), opts),
      revisions: (pathOrId) => request("GET", `${normalizeCollPath(endpoint, pathOrId)}/revisions`),
      watch: (onChange, opts) => watch(collKey, onChange, withParent(opts)),
      action: async (actionName, idOrInput, maybeInput, maybeOpts) => {
        const cleanAction = String(actionName || "").replace(/^:+/, "");
        let path;
        let input;
        let opts;
        if (typeof idOrInput === "string") {
          path = `${normalizeCollPath(endpoint, idOrInput)}:${encodeURIComponent(cleanAction)}`;
          input = maybeInput && typeof maybeInput === "object" ? maybeInput : {};
          opts = maybeOpts || {};
        } else {
          path = `${endpoint}:${encodeURIComponent(cleanAction)}`;
          input = idOrInput && typeof idOrInput === "object" ? idOrInput : {};
          opts = maybeInput && typeof maybeInput === "object" ? maybeInput : {};
        }
        const res = await request("POST", path, input);
        return isOperation(res) ? await maybeWaitOperation(res, opts) : res;
      },
    };
  };

  const parentScope = (parentPath) => {
    const clean = String(parentPath || "").replace(/^\/+|\/+$/g, "");
    return {
      parent: clean,
      collection: (name) => collectionHandle(name, { parent: clean }),
      child: (segment, id) => parentScope(`${clean}/${segment}/${id}`),
    };
  };

  const applyAuthToken = (res) => {
    if (res && typeof res.token === "string" && res.token && typeof setSessionToken === "function") {
      setSessionToken(res.token);
    }
    return res;
  };
  const userIdOnly = (idOrPath) => String(idOrPath || "").replace(/^users\//, "");
  const superuserIdOnly = (idOrPath) => String(idOrPath || "").replace(/^superusers\//, "");

  const authApi = {
    ...(authController || {}),
    setToken: (tok) => {
      if (typeof setSessionToken === "function") setSessionToken(tok);
    },
    config: () => request("GET", "auth/config"),
    me: () => request("GET", "auth/me"),
    signUp: async (input = {}) =>
      applyAuthToken(await request("POST", "auth:signUp", { set_cookie: false, ...(input || {}) })),
    signInWithPassword: async (input = {}) =>
      applyAuthToken(
        await request("POST", "auth:signInWithPassword", { set_cookie: false, ...(input || {}) }),
      ),
    signInSuperuser: async (input = {}) =>
      applyAuthToken(
        await request("POST", "superusers:signInWithPassword", {
          set_cookie: false,
          ...(input || {}),
        }),
      ),
    bootstrapSuperuser: async (input = {}) =>
      applyAuthToken(
        await request("POST", "superusers:bootstrap", { set_cookie: false, ...(input || {}) }),
      ),
    signOut: async () => {
      if (authController && typeof authController.signOut === "function") {
        await authController.signOut();
        if (typeof setSessionToken === "function") setSessionToken(null);
        return { signed_out: true };
      }
      const res = await request("POST", "auth:signOut", {});
      if (typeof setSessionToken === "function") setSessionToken(null);
      return res;
    },
    changePassword: (input = {}) => request("POST", "auth:changePassword", input || {}),
    requestPasswordReset: (input = {}) => request("POST", "auth:requestPasswordReset", input || {}),
    confirmPasswordReset: (input = {}) => request("POST", "auth:confirmPasswordReset", input || {}),
    createInvite: (input = {}) => request("POST", "auth:createInvite", input || {}),
    listInvites: async () => {
      const res = await request("GET", "auth/invites");
      return res && Array.isArray(res.results) ? res.results : [];
    },
    revokeInvite: (id) => request("DELETE", `auth/invites/${encodeURIComponent(id)}`),
    getSettings: () => request("GET", "auth/settings"),
    updateSettings: (patch = {}) => request("PATCH", "auth/settings", patch || {}),
    listSuperusers: async () => {
      const res = await request("GET", "superusers");
      return res && Array.isArray(res.results) ? res.results : [];
    },
    createSuperuser: (input = {}) => request("POST", "superusers", input || {}),
    deleteSuperuser: (idOrPath) =>
      request("DELETE", `superusers/${encodeURIComponent(superuserIdOnly(idOrPath))}`),
    startOAuth: (provider, opts = {}) =>
      request("POST", `auth/oauth/${encodeURIComponent(String(provider || ""))}:start`, opts || {}),
    oauthProviders: {
      list: async () => {
        const res = await request("GET", "auth/oauth/providers");
        return res && Array.isArray(res.results) ? res.results : [];
      },
      upsert: (input = {}) => request("POST", "auth/oauth/providers", input || {}),
      delete: (id) => request("DELETE", `auth/oauth/providers/${encodeURIComponent(String(id || ""))}`),
    },
    identities: {
      list: async () => {
        const res = await request("GET", "auth/identities");
        return res && Array.isArray(res.results) ? res.results : [];
      },
      unlink: (id) => request("DELETE", `auth/identities/${encodeURIComponent(String(id || ""))}`),
    },
    startDeviceFlow: async ({ client_id = "homestead-sdk", client_name, scopes, scope, ttl_seconds } = {}) => {
      const payload = { client_id };
      if (client_name) payload.client_name = client_name;
      if (Array.isArray(scopes) && scopes.length > 0) payload.scopes = scopes;
      else if (scope) payload.scope = scope;
      if (ttl_seconds !== undefined) payload.ttl_seconds = ttl_seconds;
      const res = await doFetch(`${apiBase}/oauth/device/authorize`, {
        method: "POST",
        headers: { "content-type": "application/json", accept: "application/json" },
        body: JSON.stringify(payload),
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) {
        throw new HomesteadError(res.status, data.error || "device_authorize_failed", data.error_description || data.detail || "device authorization failed");
      }
      return data;
    },
    pollDeviceToken: async ({ device_code, client_id = "homestead-sdk", interval = 2, timeoutMs = 600_000, signal } = {}) => {
      const deadline = Date.now() + timeoutMs;
      while (Date.now() < deadline) {
        if (signal && signal.aborted) {
          throw signal.reason instanceof Error ? signal.reason : new Error("Aborted");
        }
        const res = await doFetch(`${apiBase}/oauth/token`, {
          method: "POST",
          headers: { "content-type": "application/json", accept: "application/json" },
          body: JSON.stringify({
            grant_type: "urn:ietf:params:oauth:grant-type:device_code",
            device_code,
            client_id,
          }),
          signal,
        });
        const data = await res.json().catch(() => ({}));
        if (res.ok && data.access_token) {
          if (typeof setSessionToken === "function") setSessionToken(data.access_token);
          return data;
        }
        if (data.error === "authorization_pending" || data.error === "slow_down") {
          await new Promise((r) => setTimeout(r, Math.max(100, Number(interval) * 1000)));
          continue;
        }
        throw new HomesteadError(res.status, data.error || "device_token_failed", data.error_description || "device authorization failed");
      }
      throw new HomesteadError(408, "expired_token", "device authorization timed out");
    },
    getDeviceAuthorization: (userCode) =>
      request("GET", `device-authorizations/${encodeURIComponent(String(userCode || ""))}`),
    approveDevice: (userCode, opts = {}) =>
      request("POST", `device-authorizations/${encodeURIComponent(String(userCode || ""))}:approve`, opts || {}),
    denyDevice: (userCode) =>
      request("POST", `device-authorizations/${encodeURIComponent(String(userCode || ""))}:deny`, {}),
  };

  const usersApi = {
    list: (params) => listRecords("users", params),
    get: (idOrPath, opts) => getRecord(`users/${userIdOnly(idOrPath)}`, opts),
    create: (body, opts) => createRecord("users", body, opts),
    update: (idOrPath, patch, opts) => updateRecord(`users/${userIdOnly(idOrPath)}`, patch, opts),
    delete: (idOrPath, opts) => deleteRecord(`users/${userIdOnly(idOrPath)}`, opts),
    setPassword: (idOrPath, input = {}) =>
      request("POST", `users/${encodeURIComponent(userIdOnly(idOrPath))}:setPassword`, input || {}),
    createPasswordResetToken: (idOrPath, input = {}) =>
      request(
        "POST",
        `users/${encodeURIComponent(userIdOnly(idOrPath))}:createPasswordResetToken`,
        input || {},
      ),
    revokeSessions: (idOrPath) =>
      request("POST", `users/${encodeURIComponent(userIdOnly(idOrPath))}:revokeSessions`, {}),
    impersonate: (idOrPath, input = {}) =>
      request("POST", `users/${encodeURIComponent(userIdOnly(idOrPath))}:impersonate`, input || {}),
  };

  const homestead = {
    hub,
    token: () => getTokenSync(),
    auth: authApi,
    users: usersApi,
    me: () => cachedMetaRequest("me", "sessions/current"),
    info: () => cachedMetaRequest("info", "homestead"),
    types: () => cachedMetaRequest("types", "types"),
    schemas: {
      list: () => cachedMetaRequest("types", "types"),
      get: (name) => request("GET", `types/${encodePathSegments(name)}`),
      create: async (spec, opts = {}) => maybeWaitOperation(await request("POST", "types", spec), opts),
      update: async (name, patch, opts = {}) =>
        maybeWaitOperation(await request("PATCH", `types/${encodePathSegments(name)}`, patch), opts),
      delete: async (name, opts = {}) =>
        maybeWaitOperation(
          await request("DELETE", `types/${encodePathSegments(name)}${opts && opts.force ? "?force=true" : ""}`),
          opts,
        ),
    },
    isOperation,
    operations: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && typeof opts.done === "boolean") q.set("done", String(opts.done));
        if (opts && typeof opts.max_page_size === "number") q.set("max_page_size", String(opts.max_page_size));
        else if (opts && typeof opts.maxPageSize === "number") q.set("max_page_size", String(opts.maxPageSize));
        const qs = q.toString();
        const res = await request("GET", `operations${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (path) => request("GET", operationPath(path)),
      wait: waitOperation,
      cancel: (path) => request("POST", `${operationPath(path)}:cancel`, {}),
    },
    proposals: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && opts.status) q.set("status", String(opts.status));
        if (opts && typeof opts.can_decide === "boolean") q.set("can_decide", String(opts.can_decide));
        else if (opts && typeof opts.canDecide === "boolean") q.set("can_decide", String(opts.canDecide));
        if (opts && typeof opts.max_page_size === "number") q.set("max_page_size", String(opts.max_page_size));
        else if (opts && typeof opts.maxPageSize === "number") q.set("max_page_size", String(opts.maxPageSize));
        const qs = q.toString();
        const res = await request("GET", `proposals${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (path) => request("GET", proposalPath(path)),
      create: async (input, opts = {}) =>
        maybeWaitOperation(await request("POST", "proposals", input), opts),
      approve: (path, opts = {}) => request("POST", `${proposalPath(path)}:approve`, opts || {}),
      reject: (path, opts = {}) => request("POST", `${proposalPath(path)}:reject`, opts || {}),
      requestChanges: (path, noteOrOpts = {}) => {
        const body = typeof noteOrOpts === "string" ? { note: noteOrOpts } : (noteOrOpts || {});
        return request("POST", `${proposalPath(path)}:requestChanges`, body);
      },
      revise: (path, input = {}) => request("POST", `${proposalPath(path)}:revise`, input || {}),
      undo: (path) => request("POST", `${proposalPath(path)}:undo`, {}),
    },
    groups: {
      list: async () => {
        const res = await request("GET", "groups");
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        return request("GET", `groups/${encodeURIComponent(id)}`);
      },
      create: (input) => request("POST", "groups", input || {}),
      update: (idOrPath, patch) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        return request("PATCH", `groups/${encodeURIComponent(id)}`, patch || {});
      },
      delete: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        return request("DELETE", `groups/${encodeURIComponent(id)}`);
      },
      listMembers: async (idOrPath) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        const res = await request("GET", `groups/${encodeURIComponent(id)}/members`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      addMember: (idOrPath, input) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        return request("POST", `groups/${encodeURIComponent(id)}/members`, input || {});
      },
      removeMember: (idOrPath, member) => {
        const id = String(idOrPath || "").replace(/^groups\//, "");
        const cleaned = String(member || "").replace(/^\/+/, "");
        return request("DELETE", `groups/${encodeURIComponent(id)}/members/${cleaned}`);
      },
    },
    grants: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && opts.subject) q.set("subject", String(opts.subject));
        if (opts && opts.resource) q.set("resource", String(opts.resource));
        if (opts && opts.effect) q.set("effect", String(opts.effect));
        const qs = q.toString();
        const res = await request("GET", `grants${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      forRecord: async (recordPath) => {
        const cleaned = String(recordPath || "").replace(/^\/+/, "");
        const res = await request("GET", `${cleaned}/grants`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      create: (input) => request("POST", "grants", input || {}),
      delete: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^grants\//, "");
        return request("DELETE", `grants/${encodeURIComponent(id)}`);
      },
    },
    tokens: {
      attenuate: (opts = {}) => request("POST", "tokens:attenuate", opts || {}),
    },
    policies: {
      explain: (input) => request("POST", "policies:explain", input || {}),
    },
    workers: {
      list: async () => {
        const res = await request("GET", "workers");
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^workers\//, "");
        return request("GET", `workers/${encodeURIComponent(id)}`);
      },
      create: (input = {}) => request("POST", "workers", input || {}),
      update: (idOrPath, patch = {}) => {
        const id = String(idOrPath || "").replace(/^workers\//, "");
        return request("PATCH", `workers/${encodeURIComponent(id)}`, patch || {});
      },
      delete: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^workers\//, "");
        return request("DELETE", `workers/${encodeURIComponent(id)}`);
      },
      rotateToken: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^workers\//, "");
        return request("POST", `workers/${encodeURIComponent(id)}:rotateToken`, {});
      },
    },
    hooks: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && opts.collection) q.set("collection", String(opts.collection));
        if (opts && opts.event) q.set("event", String(opts.event));
        const qs = q.toString();
        const res = await request("GET", `hooks${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^hooks\//, "");
        return request("GET", `hooks/${encodeURIComponent(id)}`);
      },
      create: (input = {}) => request("POST", "hooks", input || {}),
      update: (idOrPath, patch = {}) => {
        const id = String(idOrPath || "").replace(/^hooks\//, "");
        return request("PATCH", `hooks/${encodeURIComponent(id)}`, patch || {});
      },
      delete: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^hooks\//, "");
        return request("DELETE", `hooks/${encodeURIComponent(id)}`);
      },
    },
    actions: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && opts.collection) q.set("collection", String(opts.collection));
        const qs = q.toString();
        const res = await request("GET", `actions${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^actions\//, "");
        return request("GET", `actions/${encodeURIComponent(id)}`);
      },
      create: (input = {}) => request("POST", "actions", input || {}),
      update: (idOrPath, patch = {}) => {
        const id = String(idOrPath || "").replace(/^actions\//, "");
        return request("PATCH", `actions/${encodeURIComponent(id)}`, patch || {});
      },
      delete: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^actions\//, "");
        return request("DELETE", `actions/${encodeURIComponent(id)}`);
      },
      invoke: async (idOrPath, input = {}, opts = {}) => {
        const id = String(idOrPath || "").replace(/^actions\//, "");
        const res = await request("POST", `actions/${encodeURIComponent(id)}:invoke`, input || {});
        return isOperation(res) ? await maybeWaitOperation(res, opts) : res;
      },
    },
    invocations: {
      list: async (opts = {}) => {
        const q = new URLSearchParams();
        if (opts && opts.target_kind) q.set("target_kind", String(opts.target_kind));
        if (opts && opts.target_id) q.set("target_id", String(opts.target_id));
        if (opts && opts.worker_id) q.set("worker_id", String(opts.worker_id));
        if (opts && opts.collection) q.set("collection", String(opts.collection));
        if (opts && opts.status) q.set("status", String(opts.status));
        if (opts && typeof opts.limit === "number") q.set("limit", String(opts.limit));
        const qs = q.toString();
        const res = await request("GET", `invocations${qs ? `?${qs}` : ""}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      get: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^invocations\//, "");
        return request("GET", `invocations/${encodeURIComponent(id)}`);
      },
      replay: (idOrPath) => {
        const id = String(idOrPath || "").replace(/^invocations\//, "");
        return request("POST", `invocations/${encodeURIComponent(id)}:replay`, {});
      },
    },
    worker: (workerId, opts = {}) => {
      const cleanWorkerId = String(workerId || "").replace(/^workers\//, "");
      if (!cleanWorkerId) {
        throw new Error("worker(workerId, opts) requires a non-empty workerId");
      }
      const workerToken = opts.token || (typeof getTokenSync === "function" ? getTokenSync() : null);
      const hookHandlers = new Map(); // `${event}:${collection}` -> fn
      const actionHandlers = new Map(); // key -> fn
      let running = false;
      let stopRequested = false;

      const workerCall = async (method, path, body) => {
        const headers = { "content-type": "application/json" };
        if (workerToken) headers.authorization = `Bearer ${workerToken}`;
        const r = await doFetch(apiUrl(path), {
          method,
          headers,
          body: body === undefined ? undefined : JSON.stringify(body),
        });
        const text = await r.text();
        if (!r.ok) {
          const problem = parseProblem(text);
          throw new HomesteadError(
            r.status,
            (problem && problem.title) || r.statusText,
            (problem && problem.detail) || text,
            problem && problem.code,
          );
        }
        return text ? JSON.parse(text) : {};
      };

      const findHandler = (inv) => {
        const kind = inv && inv.kind;
        if (kind === "action") {
          const candidates = [
            inv.collection && inv.action_name ? `${inv.collection}:${inv.action_name}` : null,
            inv.action,
            inv.action ? String(inv.action).replace(/^actions\//, "") : null,
            inv.action_name,
            "*",
          ].filter(Boolean);
          for (const k of candidates) {
            if (actionHandlers.has(k)) return actionHandlers.get(k);
          }
          return null;
        }
        const coll = inv && inv.collection;
        return (
          (coll && hookHandlers.get(`${kind}:${coll}`)) ||
          hookHandlers.get(`${kind}:*`) ||
          null
        );
      };

      const handleOne = async (inv) => {
        const invId = inv.invocation_id;
        const leaseToken = inv.lease_token;
        const handler = findHandler(inv);
        if (!handler) {
          await workerCall("POST", `invocations/${encodeURIComponent(invId)}:fail`, {
            lease_token: leaseToken,
            retryable: false,
            status: 404,
            detail: `no handler registered in worker ${cleanWorkerId} for ${inv.kind}`,
          });
          return { invocation_id: invId, ok: false, unhandled: true };
        }
        const hb = inv.token
          ? createClient({ url: apiBase, token: inv.token, fetch: doFetch, offline: false })
          : null;
        const ctx = {
          ...inv,
          hs: hb,
          hb,
          heartbeat: (extendSeconds = 30) =>
            workerCall("POST", `invocations/${encodeURIComponent(invId)}:heartbeat`, {
              lease_token: leaseToken,
              extend_seconds: extendSeconds,
            }),
        };
        try {
          const res = await handler(ctx);
          let payload;
          if (inv.kind && String(inv.kind).startsWith("before_")) {
            payload =
              res && typeof res === "object" && typeof res.decision === "string"
                ? { lease_token: leaseToken, ...res }
                : { lease_token: leaseToken, decision: "allow" };
          } else if (inv.kind === "action") {
            payload =
              res && typeof res === "object" && Object.prototype.hasOwnProperty.call(res, "output")
                ? { lease_token: leaseToken, ...res }
                : { lease_token: leaseToken, output: res === undefined ? {} : res };
          } else {
            payload =
              res && typeof res === "object"
                ? { lease_token: leaseToken, ...res }
                : { lease_token: leaseToken, status: "ok" };
          }
          await workerCall("POST", `invocations/${encodeURIComponent(invId)}:complete`, payload);
          return { invocation_id: invId, ok: true };
        } catch (err) {
          const status = err && typeof err.status === "number" ? err.status : 500;
          const retryable = err && typeof err.retryable === "boolean" ? err.retryable : status >= 500;
          await workerCall("POST", `invocations/${encodeURIComponent(invId)}:fail`, {
            lease_token: leaseToken,
            retryable,
            status,
            detail: (err && err.message) || String(err),
          }).catch(() => {});
          return { invocation_id: invId, ok: false, error: err };
        }
      };

      const api = {
        id: cleanWorkerId,
        beforeCreate(collection, fn) { hookHandlers.set(`before_create:${collection}`, fn); return api; },
        beforeUpdate(collection, fn) { hookHandlers.set(`before_update:${collection}`, fn); return api; },
        beforeDelete(collection, fn) { hookHandlers.set(`before_delete:${collection}`, fn); return api; },
        afterCreate(collection, fn) { hookHandlers.set(`after_create:${collection}`, fn); return api; },
        afterUpdate(collection, fn) { hookHandlers.set(`after_update:${collection}`, fn); return api; },
        afterDelete(collection, fn) { hookHandlers.set(`after_delete:${collection}`, fn); return api; },
        onHook(event, collection, fn) { hookHandlers.set(`${event}:${collection}`, fn); return api; },
        onAuthInviteCreated(fn) { hookHandlers.set("auth_invite_created:auth", fn); return api; },
        onAuthPasswordResetRequested(fn) { hookHandlers.set("auth_password_reset_requested:auth", fn); return api; },
        onAuthEmailVerificationRequested(fn) { hookHandlers.set("auth_email_verification_requested:auth", fn); return api; },
        action(key, fn) { actionHandlers.set(String(key), fn); return api; },
        async pollOnce(pollOpts = {}) {
          const body = {
            wait_ms: typeof pollOpts.waitMs === "number" ? pollOpts.waitMs : (opts.waitMs ?? 25000),
            max_items: typeof pollOpts.maxItems === "number" ? pollOpts.maxItems : (opts.maxItems ?? 4),
            lease_seconds: typeof pollOpts.leaseSeconds === "number" ? pollOpts.leaseSeconds : (opts.leaseSeconds ?? 30),
          };
          if (opts.metadata && typeof opts.metadata === "object") {
            body.metadata = opts.metadata;
          }
          const polled = await workerCall("POST", `workers/${encodeURIComponent(cleanWorkerId)}:poll`, body);
          const invs = polled && Array.isArray(polled.invocations) ? polled.invocations : [];
          if (invs.length === 0) return [];
          return await Promise.all(invs.map((inv) => handleOne(inv)));
        },
        async start() {
          if (running) return;
          running = true;
          stopRequested = false;
          const maxConcurrency = Math.max(1, typeof opts.concurrency === "number" ? opts.concurrency : 4);
          const defaultMaxItems = opts.maxItems ?? 4;
          const inFlight = new Set();
          try {
            while (!stopRequested) {
              try {
                if (inFlight.size >= maxConcurrency) {
                  await Promise.race(inFlight);
                  continue;
                }
                const capacity = Math.max(1, Math.min(defaultMaxItems, maxConcurrency - inFlight.size));
                const body = {
                  wait_ms: opts.waitMs ?? 25000,
                  max_items: capacity,
                  lease_seconds: opts.leaseSeconds ?? 30,
                };
                if (opts.metadata && typeof opts.metadata === "object") {
                  body.metadata = opts.metadata;
                }
                const polled = await workerCall("POST", `workers/${encodeURIComponent(cleanWorkerId)}:poll`, body);
                const invs = polled && Array.isArray(polled.invocations) ? polled.invocations : [];
                for (const inv of invs) {
                  const p = handleOne(inv).finally(() => {
                    inFlight.delete(p);
                  });
                  inFlight.add(p);
                }
              } catch (err) {
                if (typeof opts.onError === "function") {
                  try { opts.onError(err); } catch (_) { /* ignore */ }
                }
                if (!stopRequested) {
                  await new Promise((r) => setTimeout(r, 1000));
                }
              }
            }
            if (inFlight.size > 0) {
              await Promise.allSettled([...inFlight]);
            }
          } finally {
            running = false;
          }
        },
        stop() {
          stopRequested = true;
        },
      };
      return api;
    },
    openapi: () => request("GET", "openapi.json"),
    search: searchRecords,
    searchDetailed: searchRecordsDetailed,
    reindexSearch,
    collection: collectionHandle,
    parent: parentScope,
    // Polymorphic AEP-122 path shortcuts
    get: getRecord,
    update: updateRecord,
    mutate: mutateRecord,
    delete: deleteRecord,
    undelete: undeleteRecord,
    revisions: (path) => request("GET", `${path}/revisions`),
    offline,
    state: {
      get: getAppState,
      update: updateAppState,
    },
    records: {
      list: listRecords,
      listAll,
      iterate: iterateRecords,
      get: getRecord,
      batchGet: batchGetRecords,
      create: createRecord,
      update: updateRecord,
      mutate: mutateRecord,
      delete: deleteRecord,
      undelete: undeleteRecord,
      revisions: (path) => request("GET", `${path}/revisions`),
      watch,
    },
    links: {
      list: async (path, opts = {}) => {
        const q = new URLSearchParams({ path });
        const rel = opts.relation ?? opts.rel;
        if (rel) q.set("relation", rel);
        if (opts.direction) q.set("direction", opts.direction);
        const res = await request("GET", `links?${q.toString()}`);
        return res && Array.isArray(res.results) ? res.results : [];
      },
      create: async (fromPath, relation, toPath, opts = {}) =>
        maybeWaitOperation(
          await request("POST", "links", { from_path: fromPath, relation, to_path: toPath }),
          opts,
        ),
      delete: async (fromPath, relation, toPath, opts = {}) => {
        const q = new URLSearchParams({ from_path: fromPath, relation, to_path: toPath });
        return maybeWaitOperation(await request("DELETE", `links?${q.toString()}`), opts);
      },
    },
    blobs: {
      get: (path) => request("GET", blobPath(path)),
      /** A URL usable in <img src>, signed with this client's current token. Supports `{ variant, format }`. */
      url: (path, opts = {}) => `${apiUrl(`${blobPath(path)}:download`)}${blobQuery(opts, true)}`,
      upload: (file, opts = {}) =>
        request("POST", `blobs${opts.owner ? `?owner=${encodeURIComponent(opts.owner)}` : ""}`, file, {
          "content-type": file.type || "application/octet-stream",
        }),
      download: async (path, opts = {}) =>
        (await requestRaw("GET", `${blobPath(path)}:download${blobQuery(opts, false)}`)).blob(),
      downloadText: async (path) => (await requestRaw("GET", `${blobPath(path)}:download`)).text(),
      inspect: (path) => request("GET", `${blobPath(path)}:inspect`),
      reprocess: (path) => request("POST", `${blobPath(path)}:reprocess`),
      delete: async (path, opts = {}) =>
        maybeWaitOperation(await request("DELETE", blobPath(path)), opts),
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
  return { client: homestead, ensureOfflineReady };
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

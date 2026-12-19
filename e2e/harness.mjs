// Opaque-Box E2E Test Harness for homestead2 (Node.js v22 ESM, zero external deps).
// Interacts with homestead-hub, homestead CLI, Web SDK, Registry, and mDNS strictly
// via documented external protocols, binaries, and files.

import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import dgram from 'node:dgram';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

export const REPO_ROOT = path.resolve(__dirname, '..');
export const HUB_BIN =
  process.env.HOMESTEAD_BIN ||
  process.env.HOMESTEAD_HUB_BIN ||
  path.join(REPO_ROOT, 'target/debug/homestead');
export const CLI_BIN =
  process.env.HOMESTEAD_CLI_BIN || path.join(REPO_ROOT, 'target/debug/homestead');
export const DEFAULT_TIMEOUT_MS = Number(process.env.HOMESTEAD_E2E_TIMEOUT_MS || 15000);

export const MDNS_GROUP = '224.0.0.251';
export const MDNS_PORT = 5353;
export const DNS_TYPE = Object.freeze({
  A: 1,
  PTR: 12,
  TXT: 16,
  SRV: 33,
  ANY: 255,
});

// Deterministic valid 1x1 transparent PNG (68 bytes) & minimal valid PDF-1.4 fixtures
export const TINY_PNG_BASE64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=';
export const TINY_PNG_BUFFER = Buffer.from(TINY_PNG_BASE64, 'base64');
export const TINY_PDF_BUFFER = Buffer.from(
  '%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n',
  'utf8',
);

export function makeOversizedPngBuffer(bytes = 10 * 1024 * 1024 + 1024) {
  const total = Math.max(bytes, TINY_PNG_BUFFER.length);
  const buf = Buffer.alloc(total);
  TINY_PNG_BUFFER.copy(buf, 0);
  return buf;
}

// ---------------------------------------------------------------------------
// Direct SQLite helpers (for legacy migration seeding & read-only audit checks)
// ---------------------------------------------------------------------------

export function setSqliteSetting(dbPath, key, value) {
  const db = new DatabaseSync(dbPath);
  try {
    const serialized = typeof value === 'string' ? value : JSON.stringify(value);
    db.prepare('INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)').run(key, serialized);
  } finally {
    db.close();
  }
}

export function readSqliteRows(dbPath, sql, params = []) {
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const rows = db.prepare(sql).all(...params);
    // Strip node:sqlite null-prototype objects so assert.deepEqual works with plain literals
    return rows.map((r) => ({ ...r }));
  } finally {
    db.close();
  }
}

// ---------------------------------------------------------------------------
// Basic helpers: ports, temp dirs, timing, filesystem
// ---------------------------------------------------------------------------

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export class FatalWaitError extends Error {
  constructor(message, options) {
    super(message, options);
    this.name = 'FatalWaitError';
    this.fatal = true;
  }
}

export async function waitFor(fn, { timeoutMs = DEFAULT_TIMEOUT_MS, intervalMs = 50, label = 'condition' } = {}) {
  const deadline = Date.now() + timeoutMs;
  let lastError = null;
  while (Date.now() < deadline) {
    try {
      const val = await fn();
      if (val) return val;
    } catch (err) {
      if (err?.fatal) throw err;
      lastError = err;
    }
    await sleep(intervalMs);
  }
  const extra = lastError ? ` (last error: ${lastError.message})` : '';
  throw new Error(`Timed out after ${timeoutMs}ms waiting for ${label}${extra}`);
}

export function getFreePort(host = '127.0.0.1') {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, host, () => {
      const addr = srv.address();
      const port = typeof addr === 'object' && addr ? addr.port : 0;
      srv.close((err) => {
        if (err) reject(err);
        else resolve(port);
      });
    });
  });
}

export function makeTempDir(prefix = 'homestead-e2e-') {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

export function cleanupDir(dir) {
  if (!dir) return;
  try {
    fs.rmSync(dir, { recursive: true, force: true });
  } catch {
    // best-effort teardown
  }
}

export function readDirFiles(rootDir, excludeNames = new Set(['.git', 'node_modules', '.DS_Store', '.homestead-dev.json', 'AGENTS.md', 'CLAUDE.md', '.claude', '.mcp.json'])) {
  const out = {};
  function walk(current, relPrefix) {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      if (excludeNames.has(entry.name) || entry.name.startsWith('.')) continue;
      const full = path.join(current, entry.name);
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        walk(full, rel);
      } else if (entry.isFile()) {
        out[rel] = fs.readFileSync(full);
      }
    }
  }
  walk(rootDir, '');
  return out;
}

export function listJsonFilesRecursive(rootDir) {
  const out = [];
  if (!fs.existsSync(rootDir)) return out;
  function walk(current) {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith('.json')) {
        out.push(full);
      }
    }
  }
  walk(rootDir);
  out.sort();
  return out;
}

// ---------------------------------------------------------------------------
// Zero-dependency JS Lexer & Console / Registry Copy & Badge Scanners
// ---------------------------------------------------------------------------

const JS_PREFIX_KEYWORDS = new Set([
  'return',
  'throw',
  'case',
  'default',
  'typeof',
  'void',
  'delete',
  'in',
  'instanceof',
  'new',
  'of',
  'await',
  'yield',
  'do',
  'else',
]);
const JS_CTRL_KEYWORDS = new Set(['if', 'while', 'for', 'with']);

function isIdentStart(ch) {
  const c = ch.charCodeAt(0);
  return (
    (c >= 65 && c <= 90) ||
    (c >= 97 && c <= 122) ||
    c === 95 ||
    c === 36
  );
}

function isIdentPart(ch) {
  const c = ch.charCodeAt(0);
  return isIdentStart(ch) || (c >= 48 && c <= 57);
}

function decodeJsEscape(source, pos, len) {
  if (pos >= len) return { char: '', next: pos, newlines: 0 };
  const esc = source[pos];
  if (esc === '\n') return { char: '', next: pos + 1, newlines: 1 };
  if (esc === '\r') {
    if (pos + 1 < len && source[pos + 1] === '\n') {
      return { char: '', next: pos + 2, newlines: 1 };
    }
    return { char: '', next: pos + 1, newlines: 0 };
  }
  if (esc === 'n') return { char: '\n', next: pos + 1, newlines: 0 };
  if (esc === 'r') return { char: '\r', next: pos + 1, newlines: 0 };
  if (esc === 't') return { char: '\t', next: pos + 1, newlines: 0 };
  if (esc === '\\') return { char: '\\', next: pos + 1, newlines: 0 };
  if (esc === "'") return { char: "'", next: pos + 1, newlines: 0 };
  if (esc === '"') return { char: '"', next: pos + 1, newlines: 0 };
  if (esc === '`') return { char: '`', next: pos + 1, newlines: 0 };
  return { char: esc, next: pos + 1, newlines: 0 };
}

/**
 * Tokenizes JavaScript source and extracts all string and template-literal static chunks
 * without regex desynchronization across comments, regex literals, division, or nested
 * `${ ... }` template expressions.
 *
 * Returns `Array<{ value: string, kind: 'string' | 'template', line: number, templateText?: string }>`.
 */
export function extractJsStringLiterals(source) {
  const literals = [];
  const len = source.length;
  let i = 0;
  let line = 1;
  let canRegex = true;
  let lastWord = '';
  let prevWasDot = false;
  const parenCtrlStack = [];
  const tplStack = [];

  function scanTemplateChunk() {
    const frame = tplStack[tplStack.length - 1];
    const startLine = line;
    let chunk = '';
    while (i < len) {
      const ch = source[i];
      if (ch === '`') {
        i += 1;
        const entry = { value: chunk, kind: 'template', line: startLine, templateText: '' };
        literals.push(entry);
        frame.chunks.push(entry);
        const full = frame.chunks.map((c) => c.value).join(' ');
        for (const c of frame.chunks) c.templateText = full;
        tplStack.pop();
        canRegex = false;
        lastWord = '';
        prevWasDot = false;
        return;
      }
      if (ch === '$' && i + 1 < len && source[i + 1] === '{') {
        i += 2;
        const entry = { value: chunk, kind: 'template', line: startLine, templateText: '' };
        literals.push(entry);
        frame.chunks.push(entry);
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        return;
      }
      if (ch === '\\') {
        const dec = decodeJsEscape(source, i + 1, len);
        chunk += dec.char;
        line += dec.newlines;
        i = dec.next;
        continue;
      }
      if (ch === '\n') line += 1;
      chunk += ch;
      i += 1;
    }
    // Unterminated template fallback
    const entry = { value: chunk, kind: 'template', line: startLine, templateText: '' };
    literals.push(entry);
    frame.chunks.push(entry);
    const full = frame.chunks.map((c) => c.value).join(' ');
    for (const c of frame.chunks) c.templateText = full;
    tplStack.pop();
  }

  while (i < len) {
    const ch = source[i];

    // Whitespace
    if (ch === ' ' || ch === '\t' || ch === '\r' || ch === '\f' || ch === '\v') {
      i += 1;
      continue;
    }
    if (ch === '\n') {
      line += 1;
      i += 1;
      continue;
    }

    // Line comment
    if (ch === '/' && i + 1 < len && source[i + 1] === '/') {
      i += 2;
      while (i < len && source[i] !== '\n') i += 1;
      continue;
    }

    // Block comment
    if (ch === '/' && i + 1 < len && source[i + 1] === '*') {
      i += 2;
      while (i < len) {
        if (source[i] === '\n') line += 1;
        if (source[i] === '*' && i + 1 < len && source[i + 1] === '/') {
          i += 2;
          break;
        }
        i += 1;
      }
      continue;
    }

    // Single or double quoted string
    if (ch === "'" || ch === '"') {
      const quote = ch;
      const startLine = line;
      i += 1;
      let val = '';
      while (i < len) {
        const c = source[i];
        if (c === quote) {
          i += 1;
          break;
        }
        if (c === '\\') {
          const dec = decodeJsEscape(source, i + 1, len);
          val += dec.char;
          line += dec.newlines;
          i = dec.next;
          continue;
        }
        if (c === '\n') {
          line += 1;
          i += 1;
          break;
        }
        val += c;
        i += 1;
      }
      literals.push({ value: val, kind: 'string', line: startLine });
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Template literal start
    if (ch === '`') {
      i += 1;
      tplStack.push({ braceDepth: 0, chunks: [] });
      scanTemplateChunk();
      continue;
    }

    // Braces (with template `${ ... }` tracking)
    if (ch === '{') {
      if (tplStack.length > 0) tplStack[tplStack.length - 1].braceDepth += 1;
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      continue;
    }
    if (ch === '}') {
      if (tplStack.length > 0) {
        const top = tplStack[tplStack.length - 1];
        if (top.braceDepth === 0) {
          i += 1;
          scanTemplateChunk();
          continue;
        }
        top.braceDepth -= 1;
      }
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Regex literal vs division
    if (ch === '/') {
      if (canRegex) {
        i += 1;
        let inCharClass = false;
        while (i < len) {
          const c = source[i];
          if (c === '\\') {
            i += 2;
            continue;
          }
          if (c === '[' && !inCharClass) {
            inCharClass = true;
            i += 1;
            continue;
          }
          if (c === ']' && inCharClass) {
            inCharClass = false;
            i += 1;
            continue;
          }
          if (c === '/' && !inCharClass) {
            i += 1;
            break;
          }
          if (c === '\n') {
            line += 1;
            i += 1;
            break;
          }
          i += 1;
        }
        while (i < len && /[a-zA-Z]/.test(source[i])) i += 1;
        canRegex = false;
        lastWord = '';
        prevWasDot = false;
        continue;
      }
      if (i + 1 < len && source[i + 1] === '=') i += 2;
      else i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Parentheses
    if (ch === '(') {
      parenCtrlStack.push(JS_CTRL_KEYWORDS.has(lastWord));
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      continue;
    }
    if (ch === ')') {
      const isCtrl = parenCtrlStack.length > 0 ? parenCtrlStack.pop() : false;
      i += 1;
      canRegex = isCtrl;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Spread or dot or leading-dot float
    if (ch === '.') {
      if (source[i + 1] === '.' && source[i + 2] === '.') {
        i += 3;
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        continue;
      }
      if (i + 1 < len && source[i + 1] >= '0' && source[i + 1] <= '9') {
        i += 1;
        while (i < len && /[0-9a-zA-Z._]/.test(source[i])) {
          if ((source[i] === 'e' || source[i] === 'E') && (source[i + 1] === '+' || source[i + 1] === '-')) {
            i += 2;
          } else {
            i += 1;
          }
        }
        canRegex = false;
        lastWord = '';
        prevWasDot = false;
        continue;
      }
      i += 1;
      prevWasDot = true;
      canRegex = false;
      lastWord = '';
      continue;
    }

    // Numbers
    if (ch >= '0' && ch <= '9') {
      i += 1;
      while (i < len && /[0-9a-zA-Z._]/.test(source[i])) {
        if ((source[i] === 'e' || source[i] === 'E') && (source[i + 1] === '+' || source[i + 1] === '-')) {
          i += 2;
        } else {
          i += 1;
        }
      }
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Identifiers / keywords
    if (isIdentStart(ch)) {
      const start = i;
      i += 1;
      while (i < len && isIdentPart(source[i])) i += 1;
      const word = source.slice(start, i);
      canRegex = !prevWasDot && JS_PREFIX_KEYWORDS.has(word);
      lastWord = prevWasDot ? '' : word;
      prevWasDot = false;
      continue;
    }

    // Closing bracket
    if (ch === ']') {
      i += 1;
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // ++ / --
    if ((ch === '+' && source[i + 1] === '+') || (ch === '-' && source[i + 1] === '-')) {
      i += 2;
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      continue;
    }

    // Other punctuators/operators
    i += 1;
    canRegex = true;
    lastWord = '';
    prevWasDot = false;
  }

  return literals;
}

/**
 * Scans JS string/template literals for user-facing occurrences of "hub" (case-insensitive),
 * stripping URLs and `/v1/...` API paths within each literal without discarding the rest of the copy.
 */
export function findHubCopyViolations(jsSource) {
  const literals = extractJsStringLiterals(jsSource);
  const hits = [];
  for (const lit of literals) {
    const prose = lit.value
      .replace(/https?:\/\/[^\s"'`<>)]+/gi, ' ')
      .replace(/homestead-relay:\/\/[^\s"'`<>)]+/gi, ' ')
      .replace(/\/v1\/[^\s"'`<>)]+/g, ' ');
    if (/\bhub\b/i.test(prose)) {
      hits.push({ line: lit.line, value: lit.value });
    }
  }
  return hits;
}

const HARD_FORBIDDEN_BADGE_RE =
  /\b(unverified|not[\s-]+verified|trusted|untrusted|trust[\s_-]?level|trust[\s_-]?badge|verified\s+(?:app|publisher)|app\s+verified)\b/i;

/**
 * Scans JS string/template literals for forbidden app trust/verified/unverified badges.
 * Standalone "verified" is allowlisted ONLY when backup-verification context ("backup") is present
 * in the literal or its enclosing template literal.
 * Does NOT flag the legitimate English verb "trust" (e.g. "Only continue if you trust that address.").
 */
export function findTrustBadgeViolations(jsSource) {
  const literals = extractJsStringLiterals(jsSource);
  const hits = [];
  for (const lit of literals) {
    if (HARD_FORBIDDEN_BADGE_RE.test(lit.value)) {
      hits.push({ line: lit.line, value: lit.value });
      continue;
    }
    if (/\bverified\b/i.test(lit.value)) {
      const ctx = lit.templateText || lit.value;
      if (!/\bbackup/i.test(ctx)) {
        hits.push({ line: lit.line, value: lit.value });
      }
    }
  }
  return hits;
}

/**
 * Lexer-aware balanced-brace extractor for a named JS function (`function fnName(...) { ... }`
 * or `async function fnName(...) { ... }`). Ignores braces inside comments, strings, templates,
 * and regex literals.
 */
export function extractJsFunctionBody(source, fnName) {
  const len = source.length;
  let i = 0;
  let canRegex = true;
  let lastWord = '';
  let prevWasDot = false;
  const parenCtrlStack = [];
  const tplStack = [];

  // Tracking state for matching `function <fnName> ( ... ) {`
  let seenFunctionKw = false;
  let matchedFnName = false;
  let paramParenDepth = 0;
  let waitingForParams = false;
  let waitingForBody = false;
  let bodyStart = -1;
  let bodyBraceDepth = 0;

  function skipTemplateChunk() {
    const frame = tplStack[tplStack.length - 1];
    while (i < len) {
      const ch = source[i];
      if (ch === '`') {
        i += 1;
        tplStack.pop();
        canRegex = false;
        lastWord = '';
        prevWasDot = false;
        return;
      }
      if (ch === '$' && i + 1 < len && source[i + 1] === '{') {
        i += 2;
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        return;
      }
      if (ch === '\\') {
        const dec = decodeJsEscape(source, i + 1, len);
        i = dec.next;
        continue;
      }
      i += 1;
    }
    if (frame) tplStack.pop();
  }

  while (i < len) {
    const ch = source[i];
    if (ch === ' ' || ch === '\t' || ch === '\r' || ch === '\n' || ch === '\f' || ch === '\v') {
      i += 1;
      continue;
    }
    if (ch === '/' && i + 1 < len && source[i + 1] === '/') {
      i += 2;
      while (i < len && source[i] !== '\n') i += 1;
      continue;
    }
    if (ch === '/' && i + 1 < len && source[i + 1] === '*') {
      i += 2;
      while (i < len) {
        if (source[i] === '*' && i + 1 < len && source[i + 1] === '/') {
          i += 2;
          break;
        }
        i += 1;
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      const quote = ch;
      i += 1;
      while (i < len) {
        const c = source[i];
        if (c === quote) {
          i += 1;
          break;
        }
        if (c === '\\') {
          i += 2;
          continue;
        }
        if (c === '\n') {
          i += 1;
          break;
        }
        i += 1;
      }
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === '`') {
      i += 1;
      tplStack.push({ braceDepth: 0 });
      skipTemplateChunk();
      seenFunctionKw = false;
      continue;
    }
    if (ch === '/') {
      if (canRegex) {
        i += 1;
        let inCharClass = false;
        while (i < len) {
          const c = source[i];
          if (c === '\\') {
            i += 2;
            continue;
          }
          if (c === '[' && !inCharClass) {
            inCharClass = true;
            i += 1;
            continue;
          }
          if (c === ']' && inCharClass) {
            inCharClass = false;
            i += 1;
            continue;
          }
          if (c === '/' && !inCharClass) {
            i += 1;
            break;
          }
          if (c === '\n') {
            i += 1;
            break;
          }
          i += 1;
        }
        while (i < len && /[a-zA-Z]/.test(source[i])) i += 1;
        canRegex = false;
        lastWord = '';
        prevWasDot = false;
        seenFunctionKw = false;
        continue;
      }
      i += i + 1 < len && source[i + 1] === '=' ? 2 : 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === '{') {
      if (tplStack.length > 0) {
        tplStack[tplStack.length - 1].braceDepth += 1;
      } else if (bodyStart >= 0) {
        bodyBraceDepth += 1;
      } else if (waitingForBody) {
        bodyStart = i;
        bodyBraceDepth = 1;
        waitingForBody = false;
      }
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === '}') {
      if (tplStack.length > 0) {
        const top = tplStack[tplStack.length - 1];
        if (top.braceDepth === 0) {
          i += 1;
          skipTemplateChunk();
          continue;
        }
        top.braceDepth -= 1;
        i += 1;
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        continue;
      }
      if (bodyStart >= 0) {
        bodyBraceDepth -= 1;
        i += 1;
        if (bodyBraceDepth === 0) {
          return source.slice(bodyStart, i);
        }
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        continue;
      }
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === '(') {
      parenCtrlStack.push(JS_CTRL_KEYWORDS.has(lastWord));
      if (tplStack.length === 0 && bodyStart < 0) {
        if (waitingForParams) {
          waitingForParams = false;
          paramParenDepth = 1;
        } else if (paramParenDepth > 0) {
          paramParenDepth += 1;
        }
      }
      i += 1;
      canRegex = true;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === ')') {
      const isCtrl = parenCtrlStack.length > 0 ? parenCtrlStack.pop() : false;
      if (tplStack.length === 0 && bodyStart < 0 && paramParenDepth > 0) {
        paramParenDepth -= 1;
        if (paramParenDepth === 0 && matchedFnName) {
          waitingForBody = true;
          matchedFnName = false;
        }
      }
      i += 1;
      canRegex = isCtrl;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (ch === '.') {
      if (source[i + 1] === '.' && source[i + 2] === '.') {
        i += 3;
        canRegex = true;
        lastWord = '';
        prevWasDot = false;
        seenFunctionKw = false;
        continue;
      }
      i += 1;
      prevWasDot = true;
      canRegex = false;
      lastWord = '';
      seenFunctionKw = false;
      continue;
    }
    if (ch >= '0' && ch <= '9') {
      i += 1;
      while (i < len && /[0-9a-zA-Z._]/.test(source[i])) i += 1;
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if (isIdentStart(ch)) {
      const start = i;
      i += 1;
      while (i < len && isIdentPart(source[i])) i += 1;
      const word = source.slice(start, i);
      if (tplStack.length === 0 && bodyStart < 0 && paramParenDepth === 0) {
        if (!prevWasDot && word === 'function') {
          seenFunctionKw = true;
          waitingForParams = false;
          matchedFnName = false;
          waitingForBody = false;
        } else if (seenFunctionKw && word === fnName) {
          seenFunctionKw = false;
          matchedFnName = true;
          waitingForParams = true;
        } else {
          seenFunctionKw = false;
          waitingForParams = false;
          matchedFnName = false;
          waitingForBody = false;
        }
      }
      canRegex = !prevWasDot && JS_PREFIX_KEYWORDS.has(word);
      lastWord = prevWasDot ? '' : word;
      prevWasDot = false;
      continue;
    }
    if (ch === ']') {
      i += 1;
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    if ((ch === '+' && source[i + 1] === '+') || (ch === '-' && source[i + 1] === '-')) {
      i += 2;
      canRegex = false;
      lastWord = '';
      prevWasDot = false;
      seenFunctionKw = false;
      continue;
    }
    i += 1;
    canRegex = true;
    lastWord = '';
    prevWasDot = false;
    seenFunctionKw = false;
  }

  return null;
}

// ---------------------------------------------------------------------------
// Bundle encoding, canonical bundle_sha256, pure-Node .tar.gz, PKCE S256
// ---------------------------------------------------------------------------

export function encodeBundleFiles(filesMap) {
  const encoded = {};
  for (const [relPath, content] of Object.entries(filesMap)) {
    const buf = Buffer.isBuffer(content)
      ? content
      : content instanceof Uint8Array
        ? Buffer.from(content)
        : Buffer.from(String(content), 'utf8');
    encoded[relPath] = buf.toString('base64');
  }
  return encoded;
}

/**
 * Exact canonical `homestead_core::app::bundle_digest` algorithm:
 * - Sort relative POSIX paths bytewise by UTF-8 bytes
 * - For each path, update outer SHA-256 with:
 *     utf8(path) || 0x00 || raw_32byte_sha256(content) || 0x0a
 * - Lowercase 64-char hex digest.
 */
export function computeBundleSha256(filesMap) {
  const outer = crypto.createHash('sha256');
  const paths = Object.keys(filesMap).sort((a, b) =>
    Buffer.compare(Buffer.from(a, 'utf8'), Buffer.from(b, 'utf8')),
  );
  for (const p of paths) {
    const raw = filesMap[p];
    const content = Buffer.isBuffer(raw)
      ? raw
      : raw instanceof Uint8Array
        ? Buffer.from(raw)
        : Buffer.from(String(raw), 'utf8');
    const inner = crypto.createHash('sha256').update(content).digest(); // 32 raw bytes
    outer.update(Buffer.from(p, 'utf8'));
    outer.update(Buffer.from([0x00]));
    outer.update(inner);
    outer.update(Buffer.from([0x0a]));
  }
  return outer.digest('hex');
}

function writeOctalField(buf, offset, length, value) {
  const octal = value.toString(8).padStart(length - 1, '0');
  buf.write(octal.slice(-(length - 1)), offset, length - 1, 'ascii');
  buf[offset + length - 1] = 0;
}

/**
 * Pure-Node POSIX ustar .tar.gz builder (zero external deps).
 * `entriesMap` maps archive paths (e.g. "repo-sha/examples/foo/manifest.json")
 * to UTF-8 strings or Buffers.
 */
export function buildTarGz(entriesMap) {
  const blocks = [];
  const paths = Object.keys(entriesMap).sort((a, b) =>
    Buffer.compare(Buffer.from(a, 'utf8'), Buffer.from(b, 'utf8')),
  );
  const mtime = Math.floor(Date.now() / 1000);

  for (const entryPath of paths) {
    const raw = entriesMap[entryPath];
    const content = Buffer.isBuffer(raw)
      ? raw
      : raw instanceof Uint8Array
        ? Buffer.from(raw)
        : Buffer.from(String(raw), 'utf8');

    const header = Buffer.alloc(512, 0);
    let namePart = entryPath;
    let prefixPart = '';
    if (Buffer.byteLength(entryPath, 'utf8') > 100) {
      let found = false;
      let searchFrom = entryPath.length - 1;
      while (searchFrom > 0) {
        const idx = entryPath.lastIndexOf('/', searchFrom);
        if (idx <= 0) break;
        const candPrefix = entryPath.slice(0, idx);
        const candName = entryPath.slice(idx + 1);
        const nameBytes = Buffer.byteLength(candName, 'utf8');
        if (nameBytes > 100) {
          // Any split further left makes candName even longer
          break;
        }
        if (nameBytes > 0 && Buffer.byteLength(candPrefix, 'utf8') <= 155) {
          prefixPart = candPrefix;
          namePart = candName;
          found = true;
          break;
        }
        searchFrom = idx - 1;
      }
      if (!found) {
        throw new Error(`Tar entry path exceeds POSIX ustar limits: ${entryPath}`);
      }
    }

    header.write(namePart, 0, 100, 'utf8');
    writeOctalField(header, 100, 8, 0o644); // mode
    writeOctalField(header, 108, 8, 0); // uid
    writeOctalField(header, 116, 8, 0); // gid
    writeOctalField(header, 124, 12, content.length); // size
    writeOctalField(header, 136, 12, mtime); // mtime
    header.fill(0x20, 148, 156); // checksum placeholder (8 spaces)
    header[156] = 0x30; // typeflag '0' (regular file)
    header.write('ustar\0', 257, 6, 'ascii');
    header.write('00', 263, 2, 'ascii');
    if (prefixPart) {
      header.write(prefixPart, 345, 155, 'utf8');
    }

    let sum = 0;
    for (let i = 0; i < 512; i++) sum += header[i];
    const chk = sum.toString(8).padStart(6, '0');
    header.write(chk, 148, 6, 'ascii');
    header[154] = 0;
    header[155] = 0x20;

    blocks.push(header);
    if (content.length > 0) {
      blocks.push(content);
      const rem = content.length % 512;
      if (rem !== 0) {
        blocks.push(Buffer.alloc(512 - rem, 0));
      }
    }
  }

  // Two 512-byte zero blocks mark EOF in tar
  blocks.push(Buffer.alloc(1024, 0));
  const tarBuf = Buffer.concat(blocks);
  return zlib.gzipSync(tarBuf);
}

export function pkcePair() {
  const verifier = crypto.randomBytes(32).toString('base64url'); // 43 chars in [A-Za-z0-9-_]
  const challenge = crypto.createHash('sha256').update(verifier, 'utf8').digest('base64url');
  return { verifier, challenge };
}

/**
 * Centralized CollectionResolution payload builders so all E2E tests stay aligned
 * with `homestead_core::bindings::CollectionResolution` serde representation.
 */
export const collectionResolutions = Object.freeze({
  createDefault() {
    return { mode: 'create_default' };
  },
  bindExisting({ target_collection, filter = null, defaults = {}, field_map = {} }) {
    const out = {
      mode: 'bind_existing',
      target_collection,
      defaults,
      field_map,
    };
    if (filter !== null && filter !== undefined) {
      out.filter = filter;
    }
    return out;
  },
  createSeparate(target_name) {
    return { mode: 'create_separate', target_name };
  },
});

/**
 * Builds Node-compatible `connect(...)` options for real `sdk/js/homestead.js` against a live
 * `homestead-hub` instance. Supplies full app-origin `location` (`<appId>.apps.localhost:<port>`)
 * and a Node `fetch` adapter resolving relative `/v1/*` URLs and localhost/*.localhost on `port`
 * to `http://127.0.0.1:<port>`.
 */
export function buildSdkOptions({
  port,
  appId,
  token,
  pathname = '/index.html',
  search = '',
  hash = '',
  nav = false,
  storage = null,
  history = null,
  fetchImpl = globalThis.fetch,
  ...rest
} = {}) {
  assert.ok(appId, 'sdkOptions requires a non-empty appId');
  assert.ok(port, 'sdkOptions requires a numeric hub port');
  const appHost = `${appId}.apps.localhost:${port}`;
  const appOrigin = `http://${appHost}`;
  const baseUrl = `http://127.0.0.1:${port}`;
  const location = {
    protocol: 'http:',
    host: appHost,
    hostname: `${appId}.apps.localhost`,
    port: String(port),
    origin: appOrigin,
    pathname,
    search,
    hash,
    href: `${appOrigin}${pathname}${search}${hash}`,
    assign(url) {
      throw new Error(`Unexpected SDK navigation/signIn redirect to ${url}`);
    },
  };

  function resolveSdkUrl(raw) {
    const u = new URL(raw, baseUrl);
    if (
      u.protocol === 'http:' &&
      u.port === String(port) &&
      (u.hostname === 'localhost' || u.hostname.endsWith('.localhost'))
    ) {
      u.hostname = '127.0.0.1';
    }
    return u.toString();
  }

  const sdkFetch = (input, init) => {
    if (typeof input === 'string') {
      return fetchImpl(resolveSdkUrl(input), init);
    }
    if (input instanceof URL) {
      return fetchImpl(resolveSdkUrl(input.toString()), init);
    }
    if (input && typeof input === 'object' && typeof input.url === 'string') {
      return fetchImpl(new Request(resolveSdkUrl(input.url), input), init);
    }
    return fetchImpl(input, init);
  };

  return {
    token,
    location,
    fetch: sdkFetch,
    nav,
    storage,
    history,
    ...rest,
  };
}

// ---------------------------------------------------------------------------
// Low-level node:http client (preserves custom Host headers & 302 redirects)
// ---------------------------------------------------------------------------

export function rawHttpRequest({
  host = '127.0.0.1',
  port,
  method = 'GET',
  path: reqPath = '/',
  headers = {},
  body = null,
  timeoutMs = DEFAULT_TIMEOUT_MS,
}) {
  return new Promise((resolve, reject) => {
    const outHeaders = { ...headers };
    let payload = null;
    if (body !== null && body !== undefined) {
      payload = Buffer.isBuffer(body)
        ? body
        : body instanceof Uint8Array
          ? Buffer.from(body)
          : Buffer.from(String(body), 'utf8');
      const hasCL = Object.keys(outHeaders).some((k) => k.toLowerCase() === 'content-length');
      if (!hasCL) {
        outHeaders['Content-Length'] = String(payload.length);
      }
    }

    const req = http.request(
      {
        hostname: host,
        port,
        method,
        path: reqPath,
        headers: outHeaders,
        timeout: timeoutMs,
      },
      (res) => {
        const chunks = [];
        res.on('data', (chunk) => chunks.push(chunk));
        res.on('end', () => {
          const buf = Buffer.concat(chunks);
          const text = buf.toString('utf8');
          let json = null;
          const ct = String(res.headers['content-type'] || '');
          if (ct.includes('json') || text.startsWith('{') || text.startsWith('[')) {
            try {
              json = JSON.parse(text);
            } catch {
              json = null;
            }
          }
          resolve({
            status: res.statusCode || 0,
            headers: res.headers,
            body: buf,
            text,
            json,
          });
        });
      },
    );

    req.on('timeout', () => {
      req.destroy(new Error(`HTTP ${method} ${reqPath} timed out after ${timeoutMs}ms`));
    });
    req.on('error', reject);

    if (payload) req.write(payload);
    req.end();
  });
}

// ---------------------------------------------------------------------------
// Hub lifecycle & high-level wire helpers
// ---------------------------------------------------------------------------

export async function startHub(opts = {}) {
  const host = opts.host || '127.0.0.1';
  const port = opts.port || (await getFreePort('127.0.0.1'));
  const ownedTmpDir = !opts.tmpDir;
  const tmpDir = opts.tmpDir || makeTempDir('homestead-hub-');
  const dbPath = opts.dbPath || path.join(tmpDir, 'homestead.db');
  const appsDir = opts.appsDir || path.join(tmpDir, 'apps');
  const origin = opts.origin || `http://localhost:${port}`;
  const timeoutMs = opts.timeoutMs || DEFAULT_TIMEOUT_MS;

  const env = {
    ...process.env,
    ...(opts.homeDir ? { HOME: opts.homeDir } : {}),
    ...(opts.env || {}),
  };

  const bin = opts.bin || HUB_BIN;
  const args = opts.args || [
    'serve',
    '--db',
    dbPath,
    '--apps-dir',
    appsDir,
    '--listen',
    `${host}:${port}`,
    '--origin',
    origin,
  ];

  let child = null;
  let stdout = '';
  let stderr = '';
  let setupCode = null;
  let spawnError = null;
  let exited = false;
  let exitInfo = null;

  async function stop() {
    if (child && !exited && !spawnError) {
      try {
        child.kill('SIGINT');
      } catch {
        // already dead
      }
      const deadline = Date.now() + 4000;
      while (!exited && Date.now() < deadline) {
        await sleep(30);
      }
      if (!exited) {
        try {
          child.kill('SIGTERM');
        } catch {}
        const deadline2 = Date.now() + 2000;
        while (!exited && Date.now() < deadline2) {
          await sleep(30);
        }
      }
      if (!exited) {
        try {
          child.kill('SIGKILL');
        } catch {}
      }
    }
    if (ownedTmpDir && !opts.keepDir) {
      cleanupDir(tmpDir);
    }
  }

  try {
    child = spawn(bin, args, {
      cwd: opts.cwd || tmpDir,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    });

    child.on('error', (err) => {
      spawnError = err;
      exited = true;
    });
    child.stdout.on('data', (chunk) => {
      const s = chunk.toString('utf8');
      stdout += s;
      if (!setupCode) {
        const m = stdout.match(/Setup code:\s*([A-Za-z0-9]+)/);
        if (m) setupCode = m[1];
      }
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString('utf8');
    });
    child.on('exit', (code, signal) => {
      exited = true;
      exitInfo = { code, signal };
    });

    await waitFor(
      async () => {
        if (spawnError) {
          throw new FatalWaitError(
            `Failed to spawn homestead-hub (${bin}): ${spawnError.message}`,
            { cause: spawnError },
          );
        }
        if (exited) {
          throw new FatalWaitError(
            `homestead-hub exited prematurely (code=${exitInfo?.code}, signal=${exitInfo?.signal})\nSTDOUT:\n${stdout}\nSTDERR:\n${stderr}`,
          );
        }
        try {
          const res = await rawHttpRequest({
            host: '127.0.0.1',
            port,
            method: 'GET',
            path: '/v1/homestead',
            timeoutMs: 1000,
          });
          if (res.status !== 200 || !res.json) return false;
          // If setup is not yet complete, ensure setupCode has arrived from stdout.
          if (res.json.setup_complete === false && !setupCode) return false;
          return true;
        } catch {
          return false;
        }
      },
      { timeoutMs, intervalMs: 40, label: `homestead-hub readiness on 127.0.0.1:${port}` },
    );
  } catch (err) {
    await stop();
    throw err;
  }

  async function request(
    reqPath,
    { method = 'GET', token, headers = {}, body, rawBody, hostHeader, timeoutMs: reqTimeout } = {},
  ) {
    const outHeaders = { ...headers };
    if (token && !Object.keys(outHeaders).some((k) => k.toLowerCase() === 'authorization')) {
      outHeaders.Authorization = `Bearer ${token}`;
    }
    if (hostHeader) {
      outHeaders.Host = hostHeader;
    }

    let finalBody = null;
    if (rawBody !== undefined) {
      finalBody = rawBody;
    } else if (body !== undefined && body !== null) {
      const hasCT = Object.keys(outHeaders).some((k) => k.toLowerCase() === 'content-type');
      if (!hasCT) {
        outHeaders['Content-Type'] = 'application/json';
      }
      finalBody = typeof body === 'string' || Buffer.isBuffer(body) ? body : JSON.stringify(body);
    }

    return rawHttpRequest({
      host: '127.0.0.1',
      port,
      method,
      path: reqPath,
      headers: outHeaders,
      body: finalBody,
      timeoutMs: reqTimeout || timeoutMs,
    });
  }

  async function json(reqPath, reqOpts = {}) {
    const res = await request(reqPath, reqOpts);
    return {
      status: res.status,
      headers: res.headers,
      data: res.json,
      text: res.text,
      raw: res,
    };
  }

  async function appRequest(appId, reqPath, reqOpts = {}) {
    const hostHeader = reqOpts.hostHeader || `${appId}.apps.localhost:${port}`;
    return request(reqPath, { ...reqOpts, hostHeader });
  }

  async function setup({
    homestead_name = 'Test Homestead',
    admin_id = 'alex',
    display_name = 'Alex',
    setup_code = setupCode,
    set_cookie = false,
  } = {}) {
    assert.ok(setup_code, 'setup_code was not captured from homestead-hub stdout');
    const res = await request('/v1/homestead:setup', {
      method: 'POST',
      body: { setup_code, homestead_name, admin_id, display_name, set_cookie },
    });
    assert.equal(res.status, 200, `setup failed (${res.status}): ${res.text}`);
    return res.json;
  }

  async function localSignIn(person) {
    const keyPath = `${dbPath}.local-key`;
    const key = fs.readFileSync(keyPath, 'utf8').trim();
    const body = person ? { key, person } : { key };
    const res = await request('/v1/sessions:localSignIn', {
      method: 'POST',
      body,
    });
    assert.equal(res.status, 200, `localSignIn failed (${res.status}): ${res.text}`);
    return res.json;
  }

  async function createPersonAndClaim(
    adminToken,
    { id, display_name, role = 'member', device_name = 'Test Device' },
  ) {
    const pRes = await request(`/v1/people?id=${encodeURIComponent(id)}`, {
      method: 'POST',
      token: adminToken,
      body: { display_name, role },
    });
    assert.equal(pRes.status, 200, `create person ${id} failed (${pRes.status}): ${pRes.text}`);

    const invRes = await request('/v1/invites', {
      method: 'POST',
      token: adminToken,
      body: { person: `people/${id}` },
    });
    assert.equal(invRes.status, 200, `create invite for ${id} failed (${invRes.status}): ${invRes.text}`);

    const claimRes = await request(`/v1/invites/${invRes.json.id}:claim`, {
      method: 'POST',
      body: { secret: invRes.json.secret, device_name },
    });
    assert.equal(claimRes.status, 200, `claim invite for ${id} failed (${claimRes.status}): ${claimRes.text}`);

    return {
      person: pRes.json,
      invite: invRes.json,
      token: claimRes.json.token,
      principal: claimRes.json.principal,
    };
  }

  async function installApp(adminToken, filesMap, resolutions) {
    const payload = { files: encodeBundleFiles(filesMap) };
    if (resolutions !== undefined && resolutions !== null) {
      payload.collection_resolutions = resolutions;
    }
    return request('/v1/apps:install', {
      method: 'POST',
      token: adminToken,
      body: payload,
    });
  }

  async function previewApp(adminToken, filesMap) {
    return request('/v1/apps:previewInstall', {
      method: 'POST',
      token: adminToken,
      body: { files: encodeBundleFiles(filesMap) },
    });
  }

  async function authorizePage(personToken, appId, returnTo = '/index.html') {
    const res = await request(
      `/v1/apps/${encodeURIComponent(appId)}:authorizePage?return_to=${encodeURIComponent(returnTo)}`,
      { method: 'GET', token: personToken },
    );
    assert.equal(res.status, 302, `authorizePage failed (${res.status}): ${res.text}`);
    const location = String(res.headers.location || '');
    const m = location.match(/#homestead_token=(hsp_[^&\s]+)/);
    assert.ok(m, `authorizePage Location missing #homestead_token: ${location}`);
    return { token: m[1], location, res };
  }

  async function issueAppToken(adminToken, appId) {
    const res = await request(`/v1/apps/${encodeURIComponent(appId)}:issueToken`, {
      method: 'POST',
      token: adminToken,
      body: {},
    });
    assert.equal(res.status, 200, `issueAppToken failed (${res.status}): ${res.text}`);
    return { token: res.json.token, principal: res.json.principal, res };
  }

  async function oauthFlow({
    clientName,
    redirectUri = 'http://127.0.0.1:43123/callback',
    scope,
    scopes,
    schemaVersion,
    collections,
    ai,
    approverToken,
    adminToken,
    readScopes,
    readSeconds,
    collectionResolutions,
    state = 'e2e_state',
    stopBeforeAdminApprove = false,
  }) {
    const regBody = {
      client_name: clientName,
      redirect_uris: [redirectUri],
    };
    if (scopes !== undefined) regBody.scopes = scopes;
    if (schemaVersion !== undefined) regBody.schema_version = schemaVersion;
    if (collections !== undefined) regBody.collections = collections;
    if (ai !== undefined) regBody.ai = ai;

    const regRes = await request('/oauth/register', {
      method: 'POST',
      body: regBody,
    });
    assert.equal(regRes.status, 201, `oauth/register failed (${regRes.status}): ${regRes.text}`);
    const clientId = regRes.json.client_id;

    const { verifier, challenge } = pkcePair();
    const qs = new URLSearchParams({
      response_type: 'code',
      client_id: clientId,
      redirect_uri: redirectUri,
      code_challenge: challenge,
      code_challenge_method: 'S256',
      state,
    });
    if (scope !== undefined) qs.set('scope', scope);

    const authRes = await request(`/oauth/authorize?${qs.toString()}`, { method: 'GET' });
    assert.equal(authRes.status, 302, `oauth/authorize failed (${authRes.status}): ${authRes.text}`);
    const loc = String(authRes.headers.location || '');
    const reqMatch = loc.match(/#\/(?:authorize|oauth)\/([^/?#]+)/);
    assert.ok(reqMatch, `Unexpected /oauth/authorize Location: ${loc}`);
    const reqId = reqMatch[1];

    const inspectRes = await request(`/v1/oauth-requests/${reqId}`, {
      method: 'GET',
      token: approverToken,
    });
    assert.equal(
      inspectRes.status,
      200,
      `GET /v1/oauth-requests/${reqId} failed (${inspectRes.status}): ${inspectRes.text}`,
    );

    const approveBody = {};
    if (readScopes !== undefined) approveBody.read = readScopes;
    if (readSeconds !== undefined) approveBody.read_seconds = readSeconds;
    if (collectionResolutions !== undefined && (!adminToken || approverToken === adminToken)) {
      approveBody.collection_resolutions = collectionResolutions;
    }

    const appRes = await request(`/v1/oauth-requests/${reqId}:approve`, {
      method: 'POST',
      token: approverToken,
      body: approveBody,
    });
    assert.equal(
      appRes.status,
      200,
      `POST /v1/oauth-requests/${reqId}:approve failed (${appRes.status}): ${appRes.text}`,
    );
    const cbUrl = new URL(appRes.json.redirect_uri);
    const code = cbUrl.searchParams.get('code');
    assert.ok(code, `Missing code in approve redirect_uri: ${appRes.json.redirect_uri}`);

    const form = new URLSearchParams({
      grant_type: 'authorization_code',
      code,
      client_id: clientId,
      redirect_uri: redirectUri,
      code_verifier: verifier,
    });
    const tokRes = await request('/oauth/token', {
      method: 'POST',
      headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
      rawBody: form.toString(),
    });
    assert.equal(tokRes.status, 200, `POST /oauth/token failed (${tokRes.status}): ${tokRes.text}`);

    let approval = null;
    if (adminToken && approverToken !== adminToken && !stopBeforeAdminApprove) {
      const listRes = await request('/v1/app-approvals', {
        method: 'GET',
        token: adminToken,
      });
      assert.equal(
        listRes.status,
        200,
        `GET /v1/app-approvals failed (${listRes.status}): ${listRes.text}`,
      );
      const pending = (listRes.json.results || []).find(
        (a) => a.client_id === clientId && a.state === 'pending',
      );
      if (pending) {
        const approveAppRes = await request(`/v1/app-approvals/${pending.app_key}:approve`, {
          method: 'POST',
          token: adminToken,
          body: collectionResolutions ? { collection_resolutions: collectionResolutions } : {},
        });
        assert.equal(
          approveAppRes.status,
          200,
          `POST /v1/app-approvals/${pending.app_key}:approve failed (${approveAppRes.status}): ${approveAppRes.text}`,
        );
        approval = approveAppRes.json;
      }
    }

    const sessRes = await request('/v1/sessions/current', {
      method: 'GET',
      token: tokRes.json.access_token,
    });
    const session = sessRes.status === 200 ? sessRes.json : null;
    const appId = session?.principal?.startsWith('apps/')
      ? session.principal.slice('apps/'.length)
      : null;

    return {
      clientId,
      reqId,
      oauthRequest: inspectRes.json,
      approval,
      tokens: tokRes.json,
      accessToken: tokRes.json.access_token,
      refreshToken: tokRes.json.refresh_token,
      appId,
      session,
    };
  }

  async function mcpCall(token, method, params = {}, id = 1) {
    const res = await request('/mcp', {
      method: 'POST',
      token,
      body: { jsonrpc: '2.0', id, method, params },
    });
    return { status: res.status, headers: res.headers, rpc: res.json, raw: res };
  }

  async function mcpCallTool(token, name, args = {}, id = 1) {
    const { status, headers, rpc, raw } = await mcpCall(
      token,
      'tools/call',
      { name, arguments: args },
      id,
    );
    const result = rpc?.result || null;
    const isError = Boolean(result?.isError);
    const rawText = result?.content?.[0]?.text ?? '';
    let parsed = null;
    if (status === 200 && result && !isError && rawText) {
      try {
        parsed = JSON.parse(rawText);
      } catch {
        parsed = null;
      }
    }
    return {
      status,
      headers,
      ok: status === 200 && !rpc?.error && Boolean(result) && !isError,
      isError,
      rawText,
      parsed,
      rpc,
      raw,
    };
  }

  function sdkOptions(appId, token, extraOpts = {}) {
    return buildSdkOptions({ port, appId, token, ...extraOpts });
  }

  async function uploadBlob(
    token,
    content,
    { contentType = 'application/octet-stream', headers = {}, query = '' } = {},
  ) {
    const reqPath = query ? `/v1/blobs?${query}` : '/v1/blobs';
    const rawBody =
      Buffer.isBuffer(content) || content instanceof Uint8Array
        ? Buffer.from(content)
        : Buffer.from(String(content), 'utf8');
    const res = await request(reqPath, {
      method: 'POST',
      token,
      headers: { 'Content-Type': contentType, ...headers },
      rawBody,
    });
    return {
      status: res.status,
      headers: res.headers,
      data: res.json,
      path: res.json?.path ?? null,
      text: res.text,
      raw: res,
    };
  }

  async function postSse(
    reqPath,
    {
      method = 'POST',
      token,
      headers = {},
      body,
      hostHeader,
      signal,
      timeoutMs: reqTimeout,
      onEvent,
      throwOnAbort = false,
    } = {},
  ) {
    const outHeaders = { ...headers };
    if (token && !Object.keys(outHeaders).some((k) => k.toLowerCase() === 'authorization')) {
      outHeaders.Authorization = `Bearer ${token}`;
    }
    if (hostHeader) {
      outHeaders.Host = hostHeader;
    }
    return readSseStream({
      host: '127.0.0.1',
      port,
      method,
      path: reqPath,
      headers: outHeaders,
      body,
      signal,
      timeoutMs: reqTimeout || timeoutMs,
      onEvent,
      throwOnAbort,
    });
  }

  function setHubSqliteSetting(key, value) {
    return setSqliteSetting(dbPath, key, value);
  }

  function readHubSqliteRows(sql, params = []) {
    return readSqliteRows(dbPath, sql, params);
  }

  return {
    port,
    host,
    origin,
    baseUrl: `http://127.0.0.1:${port}`,
    dbPath,
    tmpDir,
    child,
    get setupCode() {
      return setupCode;
    },
    get stdout() {
      return stdout;
    },
    get stderr() {
      return stderr;
    },
    request,
    json,
    appRequest,
    uploadBlob,
    postSse,
    setSqliteSetting: setHubSqliteSetting,
    readSqliteRows: readHubSqliteRows,
    sdkOptions,
    setup,
    localSignIn,
    createPersonAndClaim,
    installApp,
    previewApp,
    authorizePage,
    issueAppToken,
    oauthFlow,
    mcpCall,
    mcpCallTool,
    stop,
  };
}

// ---------------------------------------------------------------------------
// CLI execution helper (isolated HOMESTEAD_CONFIG_DIR)
// ---------------------------------------------------------------------------

export function runCli(
  args,
  { cwd = REPO_ROOT, env = {}, configDir, stdin, timeoutMs = DEFAULT_TIMEOUT_MS, bin = CLI_BIN } = {},
) {
  return new Promise((resolve, reject) => {
    const autoConfigDir = !configDir;
    const effectiveConfigDir = configDir || makeTempDir('homestead-cli-cfg-');

    const child = spawn(bin, args, {
      cwd,
      env: {
        ...process.env,
        HOMESTEAD_CONFIG_DIR: effectiveConfigDir,
        ...env,
      },
      stdio: ['pipe', 'pipe', 'pipe'],
    });

    let stdout = '';
    let stderr = '';
    let settled = false;

    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        try {
          child.kill('SIGKILL');
        } catch {}
        if (autoConfigDir) cleanupDir(effectiveConfigDir);
        reject(new Error(`CLI timed out after ${timeoutMs}ms: ${bin} ${args.join(' ')}`));
      }
    }, timeoutMs);

    child.stdout.on('data', (c) => {
      stdout += c.toString('utf8');
    });
    child.stderr.on('data', (c) => {
      stderr += c.toString('utf8');
    });

    child.on('error', (err) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        if (autoConfigDir) cleanupDir(effectiveConfigDir);
        reject(err);
      }
    });

    child.on('close', (code, signal) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        if (autoConfigDir) cleanupDir(effectiveConfigDir);
        resolve({ code, signal, stdout, stderr });
      }
    });

    if (stdin !== undefined && stdin !== null) {
      child.stdin.write(stdin);
    }
    child.stdin.end();
  });
}

// ---------------------------------------------------------------------------
// External Boundary Mock Servers (Ollama, LM Studio, GitHub Registry)
// ---------------------------------------------------------------------------

function startJsonHttpServer(host, port, handler) {
  return new Promise((resolve, reject) => {
    const requests = [];
    const server = http.createServer((req, res) => {
      requests.push({ method: req.method, url: req.url, headers: req.headers });
      handler(req, res);
    });
    server.on('error', reject);
    server.listen(port, host, () => {
      const addr = server.address();
      const boundPort = typeof addr === 'object' && addr ? addr.port : port;
      resolve({
        port: boundPort,
        url: `http://${host}:${boundPort}`,
        server,
        requests,
        close() {
          return new Promise((resClose) => {
            server.closeAllConnections?.();
            server.close(() => resClose());
          });
        },
      });
    });
  });
}

export function startMockOllamaServer({
  host = '127.0.0.1',
  port = 11434,
  models = ['llama3.2:latest'],
} = {}) {
  return startJsonHttpServer(host, port, (req, res) => {
    if (req.method === 'GET' && req.url === '/api/tags') {
      const payload = {
        models: models.map((m) =>
          typeof m === 'string' ? { name: m, model: m, size: 1234 } : m,
        ),
      };
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(payload));
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ error: 'not found' }));
  });
}

export function startMockLmStudioServer({
  host = '127.0.0.1',
  port = 1234,
  models = ['lmstudio-community/Meta-Llama-3.1-8B-Instruct-GGUF'],
} = {}) {
  return startJsonHttpServer(host, port, (req, res) => {
    if (req.method === 'GET' && req.url === '/v1/models') {
      const payload = {
        object: 'list',
        data: models.map((m) => (typeof m === 'string' ? { id: m, object: 'model' } : m)),
      };
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(payload));
      return;
    }
    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ error: 'not found' }));
  });
}

export function startMockRegistryServer({
  host = '127.0.0.1',
  port = 0,
  index = { apps: [], advisories: [] },
  tarballs = {},
  rawRoutes = {},
} = {}) {
  return startJsonHttpServer(host, port, (req, res) => {
    const reqUrl = String(req.url || '/');
    const pathname = reqUrl.split('?')[0];

    if (rawRoutes[pathname]) {
      const entry = rawRoutes[pathname];
      res.writeHead(entry.status || 200, entry.headers || { 'Content-Type': 'application/json' });
      res.end(entry.body);
      return;
    }

    if (pathname.endsWith('/index.json') || pathname === '/index.json') {
      res.writeHead(200, { 'Content-Type': 'application/json' });
      res.end(typeof index === 'string' ? index : JSON.stringify(index));
      return;
    }

    for (const [key, buf] of Object.entries(tarballs)) {
      if (pathname === key || pathname.endsWith(key)) {
        res.writeHead(200, { 'Content-Type': 'application/gzip' });
        res.end(buf);
        return;
      }
    }

    res.writeHead(404, { 'Content-Type': 'application/json' });
    res.end(JSON.stringify({ error: `not found: ${pathname}` }));
  });
}

// ---------------------------------------------------------------------------
// Mock AI Provider Servers (OpenAI-Compat/Ollama & Anthropic) + SSE Helpers
// ---------------------------------------------------------------------------

function abortableSleep(ms, signal) {
  if (!ms || ms <= 0) return Promise.resolve();
  if (signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    function onAbort() {
      clearTimeout(timer);
      resolve();
    }
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}

function waitForAbort(signal) {
  if (!signal || signal.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    signal.addEventListener('abort', () => resolve(), { once: true });
  });
}

function normalizeReplyItem(item) {
  if (item === null || item === undefined) return {};
  if (typeof item === 'string') return { content: item, text: item };
  return item;
}

function createMockAiServerBase({
  host = '127.0.0.1',
  port = 0,
  replies = [],
  handler = null,
  defaultReply = null,
  delayMs = 0,
  chunkDelayMs = 0,
  routeRequest,
}) {
  return new Promise((resolve, reject) => {
    const requests = [];
    const abortedRequests = [];
    const replyQueue = Array.isArray(replies) ? [...replies] : [];
    let currentHandler = typeof handler === 'function' ? handler : null;
    let reqSeq = 0;
    let disconnectedCount = 0;
    const activeAbortControllers = new Set();
    const disconnectWaiters = new Set();

    function notifyDisconnectWaiters() {
      for (const waiter of [...disconnectWaiters]) {
        if (disconnectedCount >= waiter.count) {
          disconnectWaiters.delete(waiter);
          clearTimeout(waiter.timer);
          waiter.resolve(disconnectedCount);
        }
      }
    }

    async function nextReply(reqRecord, ctx) {
      if (replyQueue.length > 0) {
        const queued = replyQueue.shift();
        const resolved = typeof queued === 'function' ? await queued(reqRecord, ctx) : queued;
        return normalizeReplyItem(resolved);
      }
      if (currentHandler) {
        const resolved = await currentHandler(reqRecord, ctx);
        return normalizeReplyItem(resolved);
      }
      const resolved =
        typeof defaultReply === 'function' ? await defaultReply(reqRecord, ctx) : defaultReply;
      return normalizeReplyItem(resolved);
    }

    const server = http.createServer((req, res) => {
      const reqAbort = new AbortController();
      activeAbortControllers.add(reqAbort);

      const reqUrl = String(req.url || '/');
      const pathname = reqUrl.split('?')[0];
      const reqRecord = {
        id: ++reqSeq,
        method: req.method,
        url: reqUrl,
        pathname,
        headers: { ...req.headers },
        body: '',
        json: null,
        timestamp: Date.now(),
        disconnected: false,
      };
      requests.push(reqRecord);

      let completed = false;
      function markDisconnected() {
        if (reqRecord.disconnected || completed || res.writableEnded) return;
        reqRecord.disconnected = true;
        disconnectedCount += 1;
        abortedRequests.push(reqRecord);
        if (!reqAbort.signal.aborted) reqAbort.abort();
        notifyDisconnectWaiters();
      }

      // Node v22 note: NEVER treat req.on('close') as a disconnect — it fires normally
      // right after req.on('end') on completed POST bodies. Only count req 'aborted' or
      // res 'close' before finish/writableEnded.
      res.on('finish', () => {
        completed = true;
        activeAbortControllers.delete(reqAbort);
      });
      req.on('aborted', markDisconnected);
      res.on('close', () => {
        activeAbortControllers.delete(reqAbort);
        if (!completed && !res.writableEnded) {
          markDisconnected();
        }
      });

      const chunks = [];
      req.on('data', (c) => chunks.push(c));
      req.on('end', async () => {
        const rawBuf = Buffer.concat(chunks);
        reqRecord.body = rawBuf.toString('utf8');
        if (reqRecord.body) {
          try {
            reqRecord.json = JSON.parse(reqRecord.body);
          } catch {
            reqRecord.json = null;
          }
        }
        try {
          await routeRequest(req, res, reqRecord, {
            signal: reqAbort.signal,
            nextReply,
            defaultDelayMs: delayMs,
            defaultChunkDelayMs: chunkDelayMs,
            sleep: (ms) => abortableSleep(ms, reqAbort.signal),
          });
        } catch (err) {
          if (!res.headersSent && !res.writableEnded && !reqAbort.signal.aborted) {
            res.writeHead(500, { 'Content-Type': 'application/json' });
            res.end(
              JSON.stringify({ error: { message: err?.message || 'mock ai server error' } }),
            );
          } else if (!res.writableEnded) {
            try {
              res.end();
            } catch {}
          }
        }
      });
    });

    server.on('error', reject);
    server.listen(port, host, () => {
      const addr = server.address();
      const boundPort = typeof addr === 'object' && addr ? addr.port : port;
      resolve({
        port: boundPort,
        url: `http://${host}:${boundPort}`,
        server,
        requests,
        abortedRequests,
        get disconnectedCount() {
          return disconnectedCount;
        },
        enqueueReply(...items) {
          replyQueue.push(...items);
        },
        setHandler(fn) {
          currentHandler = typeof fn === 'function' ? fn : null;
        },
        reset() {
          requests.length = 0;
          abortedRequests.length = 0;
          replyQueue.length = 0;
          disconnectedCount = 0;
        },
        waitForDisconnect({ count = 1, timeoutMs = 5000 } = {}) {
          if (disconnectedCount >= count) return Promise.resolve(disconnectedCount);
          return new Promise((resWait, rejWait) => {
            const waiter = {
              count,
              resolve: resWait,
              timer: setTimeout(() => {
                disconnectWaiters.delete(waiter);
                rejWait(
                  new Error(
                    `Timed out after ${timeoutMs}ms waiting for ${count} client disconnect(s) (saw ${disconnectedCount})`,
                  ),
                );
              }, timeoutMs),
            };
            disconnectWaiters.add(waiter);
          });
        },
        close() {
          for (const ac of activeAbortControllers) {
            try {
              ac.abort();
            } catch {}
          }
          activeAbortControllers.clear();
          for (const waiter of disconnectWaiters) {
            clearTimeout(waiter.timer);
          }
          disconnectWaiters.clear();
          return new Promise((resClose) => {
            server.closeAllConnections?.();
            server.close(() => resClose());
          });
        },
      });
    });
  });
}

export function startMockOpenAiServer({
  host = '127.0.0.1',
  port = 0,
  models = ['llama3.2:latest', 'llava:latest'],
  replies = [],
  handler = null,
  defaultReply = {
    content: 'Mock OpenAI response',
    usage: { prompt_tokens: 12, completion_tokens: 8, total_tokens: 20 },
  },
  delayMs = 0,
  chunkDelayMs = 0,
} = {}) {
  return createMockAiServerBase({
    host,
    port,
    replies,
    handler,
    defaultReply,
    delayMs,
    chunkDelayMs,
    async routeRequest(req, res, reqRecord, ctx) {
      if (req.method === 'GET' && reqRecord.pathname === '/api/tags') {
        const payload = {
          models: models.map((m) =>
            typeof m === 'string' ? { name: m, model: m, size: 1234 } : m,
          ),
        };
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(payload));
        return;
      }

      if (
        req.method === 'GET' &&
        (reqRecord.pathname === '/v1/models' || reqRecord.pathname === '/models')
      ) {
        const payload = {
          object: 'list',
          data: models.map((m) =>
            typeof m === 'string'
              ? { id: m, object: 'model' }
              : { id: m.id || m.name, object: 'model', ...m },
          ),
        };
        res.writeHead(200, { 'Content-Type': 'application/json' });
        res.end(JSON.stringify(payload));
        return;
      }

      if (
        req.method === 'POST' &&
        (reqRecord.pathname === '/v1/chat/completions' ||
          reqRecord.pathname === '/chat/completions')
      ) {
        const reply = await ctx.nextReply(reqRecord, ctx);
        const initialDelay = reply.delayMs ?? ctx.defaultDelayMs;
        if (initialDelay > 0) {
          await ctx.sleep(initialDelay);
          if (ctx.signal.aborted) return;
        }

        if (reply.rawBody !== undefined) {
          res.writeHead(
            reply.status || 200,
            reply.headers || { 'Content-Type': 'application/json' },
          );
          res.end(reply.rawBody);
          return;
        }

        if (reply.error !== undefined || (reply.status && reply.status >= 400)) {
          const errObj =
            typeof reply.error === 'string'
              ? { message: reply.error, type: 'server_error' }
              : reply.error || { message: 'mock openai error', type: 'server_error' };
          res.writeHead(reply.status || 500, {
            'Content-Type': 'application/json',
            ...(reply.headers || {}),
          });
          res.end(JSON.stringify({ error: errObj }));
          return;
        }

        const text =
          reply.json !== undefined
            ? JSON.stringify(reply.json)
            : (reply.content ?? reply.text ?? '');
        const firstModel =
          typeof models[0] === 'string' ? models[0] : models[0]?.name || 'llama3.2:latest';
        const model = reply.model || reqRecord.json?.model || firstModel;
        const usage = reply.usage || { prompt_tokens: 12, completion_tokens: 8, total_tokens: 20 };

        if (reqRecord.json?.stream === true || reply.stream === true) {
          res.writeHead(reply.status || 200, {
            'Content-Type': 'text/event-stream',
            'Cache-Control': 'no-cache',
            Connection: 'keep-alive',
            ...(reply.headers || {}),
          });
          res.flushHeaders?.();

          const rawChunks = reply.chunks ?? reply.streamChunks;
          const chunks = Array.isArray(rawChunks) ? rawChunks : text ? [text] : [];
          const perChunkDelay = reply.chunkDelayMs ?? ctx.defaultChunkDelayMs;

          for (let i = 0; i < chunks.length; i += 1) {
            if (ctx.signal.aborted) return;
            const frame = {
              id: `chatcmpl-mock-${reqRecord.id}`,
              object: 'chat.completion.chunk',
              model,
              choices: [{ index: 0, delta: { content: String(chunks[i]) }, finish_reason: null }],
            };
            res.write(`data: ${JSON.stringify(frame)}\n\n`);
            if (perChunkDelay > 0 && (i < chunks.length - 1 || reply.holdOpen)) {
              await ctx.sleep(perChunkDelay);
              if (ctx.signal.aborted) return;
            }
          }

          if (reply.holdOpen === true) {
            await waitForAbort(ctx.signal);
            return;
          }
          if (ctx.signal.aborted) return;

          const stopFrame = {
            id: `chatcmpl-mock-${reqRecord.id}`,
            object: 'chat.completion.chunk',
            model,
            choices: [{ index: 0, delta: {}, finish_reason: 'stop' }],
            usage,
          };
          res.write(`data: ${JSON.stringify(stopFrame)}\n\n`);
          res.write('data: [DONE]\n\n');
          res.end();
          return;
        }

        const payload = {
          id: `chatcmpl-mock-${reqRecord.id}`,
          object: 'chat.completion',
          created: Math.floor(Date.now() / 1000),
          model,
          choices: [
            {
              index: 0,
              message: { role: 'assistant', content: text },
              finish_reason: 'stop',
            },
          ],
          usage,
        };
        res.writeHead(reply.status || 200, {
          'Content-Type': 'application/json',
          ...(reply.headers || {}),
        });
        res.end(JSON.stringify(payload));
        return;
      }

      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify({ error: { message: `not found: ${reqRecord.pathname}` } }));
    },
  });
}

export function startMockAnthropicServer({
  host = '127.0.0.1',
  port = 0,
  expectedApiKey = null,
  replies = [],
  handler = null,
  defaultReply = {
    text: 'Mock Anthropic response',
    usage: { input_tokens: 14, output_tokens: 9 },
  },
  delayMs = 0,
  chunkDelayMs = 0,
} = {}) {
  return createMockAiServerBase({
    host,
    port,
    replies,
    handler,
    defaultReply,
    delayMs,
    chunkDelayMs,
    async routeRequest(req, res, reqRecord, ctx) {
      if (
        req.method === 'POST' &&
        (reqRecord.pathname === '/v1/messages' || reqRecord.pathname === '/messages')
      ) {
        if (expectedApiKey !== null && reqRecord.headers['x-api-key'] !== expectedApiKey) {
          res.writeHead(401, { 'Content-Type': 'application/json' });
          res.end(
            JSON.stringify({
              type: 'error',
              error: { type: 'authentication_error', message: 'invalid x-api-key' },
            }),
          );
          return;
        }

        const reply = await ctx.nextReply(reqRecord, ctx);
        const initialDelay = reply.delayMs ?? ctx.defaultDelayMs;
        if (initialDelay > 0) {
          await ctx.sleep(initialDelay);
          if (ctx.signal.aborted) return;
        }

        if (reply.rawBody !== undefined) {
          res.writeHead(
            reply.status || 200,
            reply.headers || { 'Content-Type': 'application/json' },
          );
          res.end(reply.rawBody);
          return;
        }

        if (reply.error !== undefined || (reply.status && reply.status >= 400)) {
          const errObj =
            typeof reply.error === 'string'
              ? { type: 'api_error', message: reply.error }
              : reply.error || { type: 'api_error', message: 'mock anthropic error' };
          res.writeHead(reply.status || 500, {
            'Content-Type': 'application/json',
            ...(reply.headers || {}),
          });
          res.end(JSON.stringify({ type: 'error', error: errObj }));
          return;
        }

        const text =
          reply.json !== undefined
            ? JSON.stringify(reply.json)
            : (reply.text ?? reply.content ?? '');
        const model = reply.model || reqRecord.json?.model || 'claude-3-5-haiku-latest';
        const usage = reply.usage || { input_tokens: 14, output_tokens: 9 };

        if (reqRecord.json?.stream === true || reply.stream === true) {
          res.writeHead(reply.status || 200, {
            'Content-Type': 'text/event-stream',
            'Cache-Control': 'no-cache',
            Connection: 'keep-alive',
            ...(reply.headers || {}),
          });
          res.flushHeaders?.();

          const msgStart = {
            type: 'message_start',
            message: {
              id: `msg_mock_${reqRecord.id}`,
              type: 'message',
              role: 'assistant',
              model,
              content: [],
              stop_reason: null,
              usage: { input_tokens: usage.input_tokens ?? 14, output_tokens: 0 },
            },
          };
          res.write(`event: message_start\ndata: ${JSON.stringify(msgStart)}\n\n`);

          const blockStart = {
            type: 'content_block_start',
            index: 0,
            content_block: { type: 'text', text: '' },
          };
          res.write(`event: content_block_start\ndata: ${JSON.stringify(blockStart)}\n\n`);

          const rawChunks = reply.chunks ?? reply.streamChunks;
          const chunks = Array.isArray(rawChunks) ? rawChunks : text ? [text] : [];
          const perChunkDelay = reply.chunkDelayMs ?? ctx.defaultChunkDelayMs;

          for (let i = 0; i < chunks.length; i += 1) {
            if (ctx.signal.aborted) return;
            const delta = {
              type: 'content_block_delta',
              index: 0,
              delta: { type: 'text_delta', text: String(chunks[i]) },
            };
            res.write(`event: content_block_delta\ndata: ${JSON.stringify(delta)}\n\n`);
            if (perChunkDelay > 0 && (i < chunks.length - 1 || reply.holdOpen)) {
              await ctx.sleep(perChunkDelay);
              if (ctx.signal.aborted) return;
            }
          }

          if (reply.holdOpen === true) {
            await waitForAbort(ctx.signal);
            return;
          }
          if (ctx.signal.aborted) return;

          res.write(
            `event: content_block_stop\ndata: ${JSON.stringify({ type: 'content_block_stop', index: 0 })}\n\n`,
          );
          res.write(
            `event: message_delta\ndata: ${JSON.stringify({
              type: 'message_delta',
              delta: { stop_reason: 'end_turn' },
              usage: { output_tokens: usage.output_tokens ?? 9 },
            })}\n\n`,
          );
          res.write(`event: message_stop\ndata: ${JSON.stringify({ type: 'message_stop' })}\n\n`);
          res.end();
          return;
        }

        const payload = {
          id: `msg_mock_${reqRecord.id}`,
          type: 'message',
          role: 'assistant',
          model,
          content: [{ type: 'text', text }],
          stop_reason: 'end_turn',
          usage,
        };
        res.writeHead(reply.status || 200, {
          'Content-Type': 'application/json',
          ...(reply.headers || {}),
        });
        res.end(JSON.stringify(payload));
        return;
      }

      res.writeHead(404, { 'Content-Type': 'application/json' });
      res.end(
        JSON.stringify({
          type: 'error',
          error: { type: 'not_found_error', message: `not found: ${reqRecord.pathname}` },
        }),
      );
    },
  });
}

// ---------------------------------------------------------------------------
// WHATWG-Compliant SSE Stream Parser & HTTP SSE Reader
// ---------------------------------------------------------------------------

export function createSseParser(onEvent) {
  const decoder = new TextDecoder('utf-8');
  let line = '';
  let pendingCr = false;
  let eventName = '';
  let dataLines = [];
  let lastEventId = null;
  let retryMs = null;

  function dispatch() {
    if (dataLines.length === 0) {
      eventName = '';
      return;
    }
    const data = dataLines.join('\n');
    let json = null;
    try {
      json = JSON.parse(data);
    } catch {
      json = null;
    }
    const ev = {
      event: eventName || 'message',
      data,
      id: lastEventId,
      retry: retryMs,
      json,
    };
    eventName = '';
    dataLines = [];
    onEvent?.(ev);
  }

  function processLine(rawLine) {
    if (rawLine === '') {
      dispatch();
      return;
    }
    if (rawLine.startsWith(':')) {
      return; // SSE comment
    }
    const colon = rawLine.indexOf(':');
    let field;
    let value;
    if (colon === -1) {
      field = rawLine;
      value = '';
    } else {
      field = rawLine.slice(0, colon);
      value = rawLine.slice(colon + 1);
      if (value.startsWith(' ')) value = value.slice(1);
    }

    if (field === 'event') {
      eventName = value;
    } else if (field === 'data') {
      dataLines.push(value);
    } else if (field === 'id') {
      if (!value.includes('\0')) lastEventId = value;
    } else if (field === 'retry') {
      if (/^\d+$/.test(value)) retryMs = Number.parseInt(value, 10);
    }
  }

  function processText(text) {
    for (let i = 0; i < text.length; i += 1) {
      const ch = text[i];
      if (pendingCr) {
        pendingCr = false;
        if (ch === '\n') continue;
      }
      if (ch === '\r') {
        processLine(line);
        line = '';
        pendingCr = true;
      } else if (ch === '\n') {
        processLine(line);
        line = '';
      } else {
        line += ch;
      }
    }
  }

  return {
    feed(chunk) {
      if (chunk === null || chunk === undefined) return;
      const text =
        typeof chunk === 'string'
          ? chunk
          : decoder.decode(chunk, { stream: true });
      if (text.length > 0) processText(text);
    },
    end() {
      const tail = decoder.decode();
      if (tail.length > 0) processText(tail);
      if (line.length > 0) {
        processLine(line);
        line = '';
      }
    },
  };
}

export function parseSseEvents(input) {
  const events = [];
  const parser = createSseParser((ev) => events.push(ev));
  if (typeof input === 'string' || Buffer.isBuffer(input) || input instanceof Uint8Array) {
    parser.feed(input);
  } else if (input && typeof input[Symbol.iterator] === 'function') {
    for (const chunk of input) parser.feed(chunk);
  }
  parser.end();
  return events;
}

export function readSseStream({
  host = '127.0.0.1',
  port,
  method = 'POST',
  path: reqPath = '/',
  headers = {},
  body = null,
  signal = null,
  timeoutMs = DEFAULT_TIMEOUT_MS,
  onEvent = null,
  throwOnAbort = false,
}) {
  return new Promise((resolve, reject) => {
    const events = [];
    const deltas = [];
    let done = null;
    let error = null;
    let status = 0;
    let resHeaders = {};
    let settled = false;
    let activeRes = null;
    let req = null;

    function makeAbortError() {
      const err = new Error('The operation was aborted');
      err.name = 'AbortError';
      return err;
    }

    function cleanup() {
      clearTimeout(timer);
      if (signal) signal.removeEventListener('abort', onAbortSignal);
    }

    function finishResolve(payload) {
      if (settled) return;
      settled = true;
      cleanup();
      resolve(payload);
    }

    function finishReject(err) {
      if (settled) return;
      settled = true;
      cleanup();
      reject(err);
    }

    function triggerAbort() {
      if (settled) return;
      if (activeRes) {
        try {
          activeRes.destroy();
        } catch {}
      }
      if (req) {
        try {
          req.destroy();
        } catch {}
      }
      if (throwOnAbort) {
        finishReject(makeAbortError());
      } else {
        finishResolve({
          status,
          headers: resHeaders,
          events,
          deltas,
          done,
          error,
          aborted: true,
          text: '',
          json: null,
        });
      }
    }

    function onAbortSignal() {
      triggerAbort();
    }

    const timer = setTimeout(() => {
      if (activeRes) {
        try {
          activeRes.destroy();
        } catch {}
      }
      if (req) {
        try {
          req.destroy();
        } catch {}
      }
      finishReject(new Error(`SSE stream timed out after ${timeoutMs}ms: ${method} ${reqPath}`));
    }, timeoutMs);

    if (signal?.aborted) {
      triggerAbort();
      return;
    }
    if (signal) {
      signal.addEventListener('abort', onAbortSignal, { once: true });
    }

    const outHeaders = { ...headers };
    if (!Object.keys(outHeaders).some((k) => k.toLowerCase() === 'accept')) {
      outHeaders.Accept = 'text/event-stream';
    }
    let payload = null;
    if (body !== null && body !== undefined) {
      if (Buffer.isBuffer(body) || body instanceof Uint8Array || typeof body === 'string') {
        payload = Buffer.isBuffer(body) ? body : Buffer.from(body);
      } else {
        payload = Buffer.from(JSON.stringify(body), 'utf8');
        if (!Object.keys(outHeaders).some((k) => k.toLowerCase() === 'content-type')) {
          outHeaders['Content-Type'] = 'application/json';
        }
      }
      if (!Object.keys(outHeaders).some((k) => k.toLowerCase() === 'content-length')) {
        outHeaders['Content-Length'] = String(payload.length);
      }
    }

    req = http.request(
      {
        host,
        port,
        method,
        path: reqPath,
        headers: outHeaders,
      },
      (res) => {
        activeRes = res;
        status = res.statusCode || 0;
        resHeaders = res.headers;

        const ct = String(res.headers['content-type'] || '').toLowerCase();
        const isSse = ct.includes('text/event-stream');

        if (!isSse) {
          const rawChunks = [];
          res.on('data', (c) => rawChunks.push(c));
          res.on('end', () => {
            const text = Buffer.concat(rawChunks).toString('utf8');
            let json = null;
            if (text) {
              try {
                json = JSON.parse(text);
              } catch {
                json = null;
              }
            }
            finishResolve({
              status,
              headers: resHeaders,
              events,
              deltas,
              done,
              error,
              aborted: false,
              text,
              json,
            });
          });
          res.on('error', (err) => {
            if (!settled) finishReject(err);
          });
          return;
        }

        const parser = createSseParser((ev) => {
          if (settled) return;
          events.push(ev);
          if (ev.event === 'delta') {
            deltas.push(ev.json !== null ? ev.json : { text: ev.data });
          } else if (ev.event === 'done') {
            done = ev.json !== null ? ev.json : ev.data;
          } else if (ev.event === 'error') {
            error = ev.json !== null ? ev.json : ev.data;
          }
          if (onEvent) {
            try {
              onEvent(ev, { abort: triggerAbort, events });
            } catch (cbErr) {
              if (activeRes) {
                try {
                  activeRes.destroy();
                } catch {}
              }
              if (req) {
                try {
                  req.destroy();
                } catch {}
              }
              finishReject(cbErr);
              return;
            }
          }
          if (signal?.aborted) {
            triggerAbort();
          }
        });

        res.on('data', (chunk) => {
          if (settled) return;
          parser.feed(chunk);
        });
        res.on('end', () => {
          if (settled) return;
          parser.end();
          finishResolve({
            status,
            headers: resHeaders,
            events,
            deltas,
            done,
            error,
            aborted: false,
            text: '',
            json: null,
          });
        });
        res.on('error', (err) => {
          if (!settled) finishReject(err);
        });
      },
    );

    req.on('error', (err) => {
      if (!settled) finishReject(err);
    });

    if (payload !== null) {
      req.write(payload);
    }
    req.end();
  });
}

// ---------------------------------------------------------------------------
// Pure-Node RFC 6762 / 6763 DNS-SD mDNS Query Builder & Packet Parser
// ---------------------------------------------------------------------------

export function encodeDnsName(name) {
  const trimmed = name.replace(/\.+$/, '');
  if (!trimmed) return Buffer.from([0]);
  const parts = trimmed.split('.');
  const chunks = [];
  for (const label of parts) {
    const lb = Buffer.from(label, 'utf8');
    if (lb.length === 0 || lb.length > 63) {
      throw new Error(`Invalid DNS label length (${lb.length}) in "${name}"`);
    }
    chunks.push(Buffer.from([lb.length]), lb);
  }
  chunks.push(Buffer.from([0]));
  return Buffer.concat(chunks);
}

/**
 * Decodes an RFC 1035 DNS name with 0xC0 compression pointer support and hop cap.
 * Returns `{ name, nextOffset }` where `nextOffset` is the byte position immediately
 * after the name (or after the first compression pointer).
 */
export function decodeDnsName(buf, startOffset, maxHops = 64) {
  if (!Buffer.isBuffer(buf)) throw new Error('DNS packet must be a Buffer');
  if (startOffset < 0 || startOffset >= buf.length) {
    throw new Error(`DNS name offset ${startOffset} out of bounds (len=${buf.length})`);
  }

  const labels = [];
  let offset = startOffset;
  let nextOffset = null;
  let hops = 0;

  while (true) {
    if (offset >= buf.length) {
      throw new Error('Truncated DNS name');
    }
    const len = buf[offset];
    if (len === 0) {
      if (nextOffset === null) nextOffset = offset + 1;
      break;
    }
    if ((len & 0xc0) === 0xc0) {
      if (offset + 1 >= buf.length) {
        throw new Error('Truncated DNS compression pointer');
      }
      const ptr = ((len & 0x3f) << 8) | buf[offset + 1];
      if (ptr >= buf.length) {
        throw new Error(`DNS compression pointer ${ptr} out of bounds (len=${buf.length})`);
      }
      if (nextOffset === null) nextOffset = offset + 2;
      hops += 1;
      if (hops > maxHops) {
        throw new Error('DNS compression pointer loop detected');
      }
      offset = ptr;
      continue;
    }
    if ((len & 0xc0) !== 0) {
      throw new Error(`Unsupported DNS label flags: 0x${len.toString(16)}`);
    }
    if (offset + 1 + len > buf.length) {
      throw new Error('Truncated DNS label');
    }
    labels.push(buf.subarray(offset + 1, offset + 1 + len).toString('utf8'));
    offset += 1 + len;
  }

  return { name: labels.join('.'), nextOffset };
}

export function buildMdnsQuery(qname, qtype = DNS_TYPE.PTR, { unicastResponse = false } = {}) {
  const header = Buffer.alloc(12, 0);
  header.writeUInt16BE(0, 0); // ID = 0
  header.writeUInt16BE(0, 2); // Flags = 0 (standard query, QR=0)
  header.writeUInt16BE(1, 4); // QDCOUNT = 1
  const nameBuf = encodeDnsName(qname);
  const tail = Buffer.alloc(4);
  tail.writeUInt16BE(qtype, 0);
  tail.writeUInt16BE(unicastResponse ? 0x8001 : 0x0001, 2); // IN (+ optional QU bit)
  return Buffer.concat([header, nameBuf, tail]);
}

function encodeTxtRdata(entries) {
  const parts = [];
  for (const s of entries) {
    const b = Buffer.from(String(s), 'utf8');
    if (b.length > 255) throw new Error(`TXT entry exceeds 255 bytes: ${s}`);
    parts.push(Buffer.from([b.length]), b);
  }
  return parts.length ? Buffer.concat(parts) : Buffer.from([0]);
}

function encodeRr(rr) {
  const nameBuf = rr.rawName || encodeDnsName(rr.name);
  let rdata;
  if (rr.type === DNS_TYPE.A) {
    const octets = String(rr.ip).split('.').map(Number);
    if (octets.length !== 4 || octets.some((o) => !Number.isInteger(o) || o < 0 || o > 255)) {
      throw new Error(`Invalid IPv4 address: ${rr.ip}`);
    }
    rdata = Buffer.from(octets);
  } else if (rr.type === DNS_TYPE.PTR) {
    rdata = rr.rawRdata || encodeDnsName(rr.target);
  } else if (rr.type === DNS_TYPE.SRV) {
    const head = Buffer.alloc(6);
    head.writeUInt16BE(rr.priority ?? 0, 0);
    head.writeUInt16BE(rr.weight ?? 0, 2);
    head.writeUInt16BE(rr.port, 4);
    rdata = Buffer.concat([head, rr.rawTarget || encodeDnsName(rr.target)]);
  } else if (rr.type === DNS_TYPE.TXT) {
    rdata = encodeTxtRdata(rr.entries || []);
  } else {
    rdata = Buffer.isBuffer(rr.rdata) ? rr.rdata : Buffer.alloc(0);
  }

  const meta = Buffer.alloc(10);
  meta.writeUInt16BE(rr.type, 0);
  meta.writeUInt16BE(rr.class ?? 0x8001, 2);
  meta.writeUInt32BE(rr.ttl ?? 120, 4);
  meta.writeUInt16BE(rdata.length, 8);
  return Buffer.concat([nameBuf, meta, rdata]);
}

export function buildMdnsResponse({ answers = [], additionals = [] } = {}) {
  const header = Buffer.alloc(12, 0);
  header.writeUInt16BE(0, 0); // ID
  header.writeUInt16BE(0x8400, 2); // QR=1, AA=1
  header.writeUInt16BE(0, 4); // QDCOUNT
  header.writeUInt16BE(answers.length, 6);
  header.writeUInt16BE(0, 8); // NSCOUNT
  header.writeUInt16BE(additionals.length, 10);
  return Buffer.concat([
    header,
    ...answers.map(encodeRr),
    ...additionals.map(encodeRr),
  ]);
}

function parseTxtRdata(rdata) {
  const entries = [];
  const map = {};
  let off = 0;
  while (off < rdata.length) {
    const len = rdata[off];
    off += 1;
    if (off + len > rdata.length) {
      throw new Error('Truncated TXT RDATA entry');
    }
    const str = rdata.subarray(off, off + len).toString('utf8');
    off += len;
    if (str.length > 0) {
      entries.push(str);
      const eq = str.indexOf('=');
      if (eq > 0) {
        map[str.slice(0, eq)] = str.slice(eq + 1);
      }
    }
  }
  return { entries, map };
}

export function parseMdnsPacket(buf) {
  if (!Buffer.isBuffer(buf)) throw new Error('mDNS packet must be a Buffer');
  if (buf.length < 12) throw new Error(`Truncated DNS header (${buf.length} bytes)`);

  const id = buf.readUInt16BE(0);
  const flags = buf.readUInt16BE(2);
  const qr = (flags & 0x8000) !== 0 ? 1 : 0;
  const aa = (flags & 0x0400) !== 0 ? 1 : 0;
  const qdcount = buf.readUInt16BE(4);
  const ancount = buf.readUInt16BE(6);
  const nscount = buf.readUInt16BE(8);
  const arcount = buf.readUInt16BE(10);

  let offset = 12;
  const questions = [];
  for (let i = 0; i < qdcount; i++) {
    const decoded = decodeDnsName(buf, offset);
    offset = decoded.nextOffset;
    if (offset + 4 > buf.length) throw new Error('Truncated DNS question');
    const qtype = buf.readUInt16BE(offset);
    const qclass = buf.readUInt16BE(offset + 2);
    offset += 4;
    questions.push({ name: decoded.name, qtype, qclass });
  }

  function readSection(count) {
    const records = [];
    for (let i = 0; i < count; i++) {
      const decoded = decodeDnsName(buf, offset);
      offset = decoded.nextOffset;
      if (offset + 10 > buf.length) throw new Error('Truncated DNS RR header');
      const type = buf.readUInt16BE(offset);
      const rrClass = buf.readUInt16BE(offset + 2);
      const ttl = buf.readUInt32BE(offset + 4);
      const rdlength = buf.readUInt16BE(offset + 8);
      offset += 10;
      if (offset + rdlength > buf.length) throw new Error('Truncated DNS RDATA');
      const rdataStart = offset;
      const rdataEnd = rdataStart + rdlength;
      const rdata = buf.subarray(rdataStart, rdataEnd);
      offset = rdataEnd;

      const rec = { name: decoded.name, type, class: rrClass, ttl, rdata };
      if (type === DNS_TYPE.A) {
        if (rdlength !== 4) throw new Error(`Invalid A RDATA length: ${rdlength}`);
        rec.ip = `${rdata[0]}.${rdata[1]}.${rdata[2]}.${rdata[3]}`;
      } else if (type === DNS_TYPE.PTR) {
        if (rdlength < 1) throw new Error(`Truncated PTR RDATA (${rdlength} bytes)`);
        const ptrDecoded = decodeDnsName(buf, rdataStart);
        if (ptrDecoded.nextOffset > rdataEnd) {
          throw new Error(`PTR RDATA name exceeds RDLENGTH (${ptrDecoded.nextOffset} > ${rdataEnd})`);
        }
        rec.target = ptrDecoded.name;
      } else if (type === DNS_TYPE.SRV) {
        if (rdlength < 7) throw new Error(`Truncated SRV RDATA (${rdlength} bytes)`);
        const priority = buf.readUInt16BE(rdataStart);
        const weight = buf.readUInt16BE(rdataStart + 2);
        const port = buf.readUInt16BE(rdataStart + 4);
        const srvDecoded = decodeDnsName(buf, rdataStart + 6);
        if (srvDecoded.nextOffset > rdataEnd) {
          throw new Error(`SRV RDATA target exceeds RDLENGTH (${srvDecoded.nextOffset} > ${rdataEnd})`);
        }
        rec.srv = { priority, weight, port, target: srvDecoded.name };
      } else if (type === DNS_TYPE.TXT) {
        rec.txt = parseTxtRdata(rdata);
      }
      records.push(rec);
    }
    return records;
  }

  const answers = readSection(ancount);
  const authorities = readSection(nscount);
  const additionals = readSection(arcount);

  return {
    id,
    flags,
    qr,
    aa,
    qdcount,
    ancount,
    nscount,
    arcount,
    questions,
    answers,
    authorities,
    additionals,
    allRecords: [...answers, ...authorities, ...additionals],
  };
}

export async function probeMdnsService({
  qname,
  qtype = DNS_TYPE.PTR,
  timeoutMs = 2500,
  retries = 3,
  match,
} = {}) {
  const socket = dgram.createSocket({ type: 'udp4', reuseAddr: true });
  const responses = [];
  const query = buildMdnsQuery(qname, qtype);

  return new Promise((resolve, reject) => {
    let finished = false;
    const timers = [];

    function finish(err) {
      if (finished) return;
      finished = true;
      for (const t of timers) clearTimeout(t);
      try {
        socket.close();
      } catch {}
      if (err) reject(err);
      else resolve(responses);
    }

    socket.on('error', (err) => finish(err));

    socket.on('message', (msg) => {
      try {
        const pkt = parseMdnsPacket(msg);
        if (pkt.qr !== 1) return; // ignore queries (including our own)
        responses.push(pkt);
        if (match && match(pkt)) {
          finish(null);
        }
      } catch {
        // ignore malformed external packets on the wire
      }
    });

    socket.bind(MDNS_PORT, () => {
      try {
        socket.addMembership(MDNS_GROUP);
        socket.setMulticastLoopback(true);
      } catch (err) {
        finish(err);
        return;
      }

      const sendOnce = () => {
        if (finished) return;
        socket.send(query, MDNS_PORT, MDNS_GROUP);
      };

      sendOnce();
      const interval = Math.max(150, Math.floor(timeoutMs / (retries + 1)));
      for (let i = 1; i < retries; i++) {
        timers.push(setTimeout(sendOnce, interval * i));
      }
      timers.push(setTimeout(() => finish(null), timeoutMs));
    });
  });
}

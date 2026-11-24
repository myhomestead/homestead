// The console: the hub's own pages for running your Homestead.
// Plain JavaScript, no build step. It signs in with the hub's HttpOnly
// cookie and sends X-Homestead-Request on every call.

const $ = (sel) => document.querySelector(sel);
const main = $("#main");

// ---------- small helpers ----------

/** Builds an element. Text is always set as text, never as HTML. */
function h(tag, attrs = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (k === "class") el.className = v;
    else el.setAttribute(k, v === true ? "" : v);
  }
  for (const kid of kids.flat()) {
    if (kid === null || kid === undefined || kid === false) continue;
    el.append(kid instanceof Node ? kid : String(kid));
  }
  return el;
}

function show(...nodes) {
  main.replaceChildren(...nodes.flat(Infinity).filter((n) => n !== null && n !== undefined && n !== false));
  main.focus();
}

class ApiError extends Error {
  constructor(status, body) {
    super((body && (body.detail || body.title)) || `Request failed (${status})`);
    this.status = status;
    this.body = body;
  }
}

async function api(method, path, body, headers = {}, _retriedStepUp = false) {
  const opts = {
    method,
    credentials: "same-origin",
    headers: { "X-Homestead-Request": "1", ...headers },
  };
  if (body !== undefined) {
    opts.headers["content-type"] = "application/json";
    opts.body = JSON.stringify(body);
  }
  const res = await fetch(`/v1/${path}`, opts);
  const text = await res.text();
  const data = text ? JSON.parse(text) : null;
  if (!res.ok) {
    const detail = (data && (data.detail || data.title)) || "";
    if (
      res.status === 403
      && !_retriedStepUp
      && detail.includes("step_up_required")
      && path !== "sessions:startStepUp"
      && path !== "sessions:finishStepUp"
      && typeof window !== "undefined"
      && window.PublicKeyCredential
    ) {
      await passkeyStepUp();
      return api(method, path, body, headers, true);
    }
    throw new ApiError(res.status, data);
  }
  if (res.headers.get("etag") && data && typeof data === "object") data.__etag = res.headers.get("etag");
  return data;
}

function errorBox(e) {
  return h("p", { class: "error", role: "alert" }, e.message || String(e));
}

/** Runs an async action from a button, showing errors next to it. */
function action(fn) {
  return async (ev) => {
    const btn = ev && ev.currentTarget;
    const old = btn && btn.textContent;
    if (btn) btn.disabled = true;
    try {
      await fn(ev);
    } catch (e) {
      const box = errorBox(e);
      if (btn && btn.parentNode) btn.parentNode.append(box);
      else alertMain(e);
    } finally {
      if (btn) {
        btn.disabled = false;
        if (old !== null) btn.textContent = old;
      }
    }
  };
}

function alertMain(e) {
  main.prepend(errorBox(e));
}

function when(t) {
  if (!t) return "";
  const d = new Date(t);
  return d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

function idFromName(name) {
  const id = name.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
  return /^[a-z]/.test(id) ? id.slice(0, 40) : `p-${id}`.slice(0, 40);
}

async function copy(text, btn) {
  try {
    await navigator.clipboard.writeText(text);
    if (btn) btn.textContent = "Copied";
    toast("Copied to clipboard", { tone: "ok", duration: 2200 });
  } catch {
    window.prompt("Copy this:", text);
  }
}

function label(text, input, hint) {
  return h("label", {}, text, input, hint ? h("span", { class: "muted" }, hint) : null);
}

function toast(message, { tone = "", actionLabel = "", onAction = null, duration = 4000 } = {}) {
  const region = $("#toast-region");
  if (!region) return;
  const item = h(
    "div",
    { class: `toast${tone ? ` ${tone}` : ""}`, role: "status" },
    h("span", {}, message),
    actionLabel && onAction
      ? h("button", {
        type: "button",
        class: "toast-action",
        onclick: async () => {
          item.remove();
          try { await onAction(); } catch (e) { alertMain(e); }
        },
      }, actionLabel)
      : null,
  );
  region.append(item);
  if (duration > 0) {
    setTimeout(() => { item.remove(); }, duration);
  }
}

function skeletonView() {
  return h(
    "div",
    { class: "skeleton-wrap", "aria-busy": "true", "aria-label": "Loading" },
    h("div", { class: "skeleton skeleton-title" }),
    h("div", { class: "skeleton skeleton-line" }),
    h("div", { class: "skeleton-grid" },
      h("div", { class: "skeleton skeleton-card" }),
      h("div", { class: "skeleton skeleton-card" }),
      h("div", { class: "skeleton skeleton-card" }),
    ),
  );
}

function emptyState({ icon = "✨", title: heading, detail, cta = null }) {
  return h(
    "div",
    { class: "empty-state" },
    h("div", { class: "empty-state-icon", "aria-hidden": "true" }, icon),
    h("h3", {}, heading),
    detail ? h("p", { class: "muted" }, detail) : null,
    cta ? h("div", { class: "row" }, cta) : null,
  );
}

const COLLECTION_ICONS = {
  photos: "🖼️",
  receipts: "🧾",
  documents: "📄",
  events: "📅",
  transactions: "💳",
  places: "📍",
  people: "👤",
  groceries: "🛒",
  grocery_items: "🛒",
  chores: "✅",
  recipes: "🍳",
  notes: "📝",
};

function collectionIcon(name) {
  const key = String(name || "").toLowerCase();
  if (COLLECTION_ICONS[key]) return COLLECTION_ICONS[key];
  if (key.includes("photo") || key.includes("image")) return "🖼️";
  if (key.includes("receipt") || key.includes("expense")) return "🧾";
  if (key.includes("doc") || key.includes("file")) return "📄";
  if (key.includes("event") || key.includes("cal")) return "📅";
  if (key.includes("grocer") || key.includes("shop")) return "🛒";
  if (key.includes("place") || key.includes("map")) return "📍";
  return "📦";
}

function appIconBadge(app) {
  const name = (app && (app.display_name || app.id)) || "A";
  const key = String(app && app.id ? app.id : name).toLowerCase();
  let glyph = null;
  if (key.includes("grocer")) glyph = "🛒";
  else if (key.includes("receipt")) glyph = "🧾";
  else if (key.includes("doc")) glyph = "📄";
  else if (key.includes("photo")) glyph = "🖼️";
  else if (key.includes("chore")) glyph = "✅";
  else if (key.includes("recipe") || key.includes("meal")) glyph = "🍳";
  else if (key.includes("cal") || key.includes("event")) glyph = "📅";
  return h("span", { class: "app-icon", "aria-hidden": "true" }, glyph || name.trim().slice(0, 1).toUpperCase());
}

function personInitials(name) {
  const parts = String(name || "?").trim().split(/\s+/).filter(Boolean);
  if (!parts.length) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
}

function timeOfDayGreeting() {
  const hr = new Date().getHours();
  if (hr < 12) return "Good morning";
  if (hr < 17) return "Good afternoon";
  return "Good evening";
}

function prettyValue(v, depth = 0) {
  if (v === null || v === undefined) return "";
  if (typeof v === "object" && "amount" in v && "currency_code" in v) {
    try {
      return new Intl.NumberFormat(undefined, { style: "currency", currency: v.currency_code }).format(v.amount);
    } catch {
      return `${v.amount} ${v.currency_code}`;
    }
  }
  if (Array.isArray(v)) {
    if (!v.length) return "";
    const hasNested = v.some((item) => item && typeof item === "object" && !("amount" in item && "currency_code" in item));
    return v.map((item) => prettyValue(item, depth + 1)).filter(Boolean).join(hasNested ? " · " : ", ");
  }
  if (typeof v === "object") {
    const entries = Object.entries(v).filter(([, val]) => val !== null && val !== undefined && val !== "");
    if (!entries.length) return "";
    if (depth >= 5) return `${entries.length} ${entries.length === 1 ? "field" : "fields"}`;
    return entries.map(([k, val]) => `${title(k)}: ${prettyValue(val, depth + 1)}`).join(", ");
  }
  if (typeof v === "boolean") return v ? "Yes" : "No";
  if (typeof v === "string" && /^\d{4}-\d\d-\d\dT/.test(v)) return when(v);
  return String(v);
}

function isPlainObject(v) {
  return Boolean(v && typeof v === "object" && !Array.isArray(v) && !("amount" in v && "currency_code" in v));
}

function prettyNode(v, depth = 0) {
  if (v === null || v === undefined || v === "") return "";
  if (depth >= 5) return prettyValue(v, depth);
  if (Array.isArray(v)) {
    if (!v.length) return h("span", { class: "muted" }, "None");
    const hasNested = v.some((item) => isPlainObject(item) || Array.isArray(item));
    if (!hasNested) return prettyValue(v, depth);
    return h("ul", { class: "nested-list" }, ...v.map((item) => h("li", {}, prettyNode(item, depth + 1))));
  }
  if (isPlainObject(v)) {
    const entries = Object.entries(v).filter(([, val]) => val !== null && val !== undefined && val !== "");
    if (!entries.length) return h("span", { class: "muted" }, "Empty");
    return h(
      "dl",
      { class: "nested-dl" },
      ...entries.flatMap(([k, val]) => [h("dt", {}, title(k)), h("dd", {}, prettyNode(val, depth + 1))]),
    );
  }
  return prettyValue(v, depth);
}

const words = (s) => s.replace(/[_-]+/g, " ");
const title = (s) => words(s).replace(/^./, (c) => c.toUpperCase());

// ---------- WebAuthn ----------

const b64 = {
  decode(s) {
    s = s.replace(/-/g, "+").replace(/_/g, "/");
    const bin = atob(s + "===".slice((s.length + 3) % 4));
    return Uint8Array.from(bin, (c) => c.charCodeAt(0)).buffer;
  },
  encode(buf) {
    const bytes = new Uint8Array(buf);
    let bin = "";
    for (const b of bytes) bin += String.fromCharCode(b);
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  },
};

async function registerPasskey(person) {
  if (!window.PublicKeyCredential) throw new Error("This browser can't make passkeys.");
  const start = await api("POST", `people/${person}:startPasskeyRegistration`, {});
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  pk.user.id = b64.decode(pk.user.id);
  for (const c of pk.excludeCredentials || []) c.id = b64.decode(c.id);
  const cred = await navigator.credentials.create({ publicKey: pk });
  return api("POST", `people/${person}:finishPasskeyRegistration`, {
    ceremony_id: start.ceremony_id,
    display_name: deviceName(),
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        attestationObject: b64.encode(cred.response.attestationObject),
        clientDataJSON: b64.encode(cred.response.clientDataJSON),
      },
    },
  });
}

async function passkeySignIn(person) {
  if (!window.PublicKeyCredential) throw new Error("This browser can't use passkeys.");
  const startBody = person ? { person: `people/${person}` } : {};
  const start = await api("POST", "sessions:startPasskeySignIn", startBody);
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  for (const c of pk.allowCredentials || []) c.id = b64.decode(c.id);
  const cred = await navigator.credentials.get({ publicKey: pk });
  return api("POST", "sessions:finishPasskeySignIn", {
    ceremony_id: start.ceremony_id,
    device_name: deviceName(),
    set_cookie: true,
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        authenticatorData: b64.encode(cred.response.authenticatorData),
        clientDataJSON: b64.encode(cred.response.clientDataJSON),
        signature: b64.encode(cred.response.signature),
        userHandle: cred.response.userHandle ? b64.encode(cred.response.userHandle) : null,
      },
    },
  });
}

async function passkeyStepUp() {
  if (!window.PublicKeyCredential) throw new Error("This browser can't use passkeys.");
  const start = await api("POST", "sessions:startStepUp", {});
  const pk = start.options.publicKey;
  pk.challenge = b64.decode(pk.challenge);
  for (const c of pk.allowCredentials || []) c.id = b64.decode(c.id);
  const cred = await navigator.credentials.get({ publicKey: pk });
  return api("POST", "sessions:finishStepUp", {
    ceremony_id: start.ceremony_id,
    credential: {
      id: cred.id,
      rawId: b64.encode(cred.rawId),
      type: cred.type,
      extensions: {},
      response: {
        authenticatorData: b64.encode(cred.response.authenticatorData),
        clientDataJSON: b64.encode(cred.response.clientDataJSON),
        signature: b64.encode(cred.response.signature),
        userHandle: cred.response.userHandle ? b64.encode(cred.response.userHandle) : null,
      },
    },
  });
}

function deviceName() {
  const ua = navigator.userAgent;
  const os = /Mac/.test(ua) ? "Mac" : /Windows/.test(ua) ? "Windows" : /iPhone|iPad/.test(ua) ? "iPhone or iPad" : /Android/.test(ua) ? "Android" : "Linux";
  const browser = /Edg\//.test(ua) ? "Edge" : /Chrome\//.test(ua) ? "Chrome" : /Firefox\//.test(ua) ? "Firefox" : /Safari\//.test(ua) ? "Safari" : "Browser";
  return `${browser} on ${os}`;
}

// ---------- PWA install & offline shell ----------

let deferredInstallPrompt = null;
window.addEventListener("beforeinstallprompt", (ev) => {
  ev.preventDefault();
  deferredInstallPrompt = ev;
});
if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("/sw.js").catch(() => {});
}

function isStandalone() {
  return window.matchMedia("(display-mode: standalone)").matches || window.navigator.standalone === true;
}

function installPwaBanner(onDismiss) {
  if (isStandalone()) return null;
  try {
    if (localStorage.getItem("homestead.pwaTip.dismissed") === "1") return null;
  } catch { /* ignore */ }
  const dismiss = () => {
    try { localStorage.setItem("homestead.pwaTip.dismissed", "1"); } catch {}
    if (onDismiss) onDismiss();
  };
  if (deferredInstallPrompt) {
    return h(
      "div",
      { class: "banner" },
      h("span", {}, "Add your Homestead to your Home Screen for one-tap access to your apps."),
      h("div", { class: "row", style: "margin-top: 0" },
        h("button", {
          class: "primary",
          onclick: async () => {
            const p = deferredInstallPrompt;
            deferredInstallPrompt = null;
            if (p) {
              p.prompt();
              await p.userChoice.catch(() => {});
            }
            dismiss();
          },
        }, "Add to Home Screen"),
        h("button", { class: "link", onclick: dismiss }, "Hide")),
    );
  }
  const isIOS = /iPhone|iPad|iPod/.test(navigator.userAgent);
  if (isIOS) {
    return h(
      "div",
      { class: "banner" },
      h("span", {}, "Tip: tap Share, then \"Add to Home Screen\" to open your Homestead like a phone app."),
      h("button", { class: "link", onclick: dismiss }, "Got it"),
    );
  }
  return null;
}

// ---------- theme & appearance ----------

const DEFAULT_EMBLEM = "🏡";
const EMBLEM_OPTIONS = ["🏡", "🌲", "☀️", "🐝", "🌊", "🏔️", "🌻", "🦉"];
const DEFAULT_ACCENT_COLOR = "#2f6f4e";
const ACCENT_PALETTE = [
  { id: "forest", label: "Forest", hex: "#2f6f4e", ink: "#1f4f36", soft: "#e4f1ea", dark: "#52a87c", darkInk: "#7ec9a2", darkSoft: "#1a3025" },
  { id: "terracotta", label: "Terracotta", hex: "#b85437", ink: "#893b24", soft: "#faeae5", dark: "#e07a5c", darkInk: "#f3a38b", darkSoft: "#3a221b" },
  { id: "ocean", label: "Ocean", hex: "#25638f", ink: "#194769", soft: "#e3eff7", dark: "#5aa0d1", darkInk: "#8cc2e8", darkSoft: "#1a2e3d" },
  { id: "plum", label: "Plum", hex: "#6d458a", ink: "#4f2f66", soft: "#f0e8f6", dark: "#a87ec7", darkInk: "#c7a8de", darkSoft: "#2d2038" },
  { id: "amber", label: "Amber", hex: "#a6631b", ink: "#78450f", soft: "#f9efe2", dark: "#d99243", darkInk: "#ebb576", darkSoft: "#362614" },
  { id: "slate", label: "Slate", hex: "#3f556b", ink: "#2b3c4d", soft: "#e8edf2", dark: "#7c9ab8", darkInk: "#a4bdd6", darkSoft: "#202b36" },
];

function getColorScheme() {
  try {
    const v = localStorage.getItem("homestead.colorScheme");
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

function setColorScheme(mode) {
  const clean = mode === "light" || mode === "dark" ? mode : "system";
  try { localStorage.setItem("homestead.colorScheme", clean); } catch {}
  applyTheme(state.homestead);
}

function isDarkActive() {
  const mode = getColorScheme();
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return Boolean(window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
}

function homesteadEmblem(hs = state.homestead) {
  const raw = hs && typeof hs.emblem === "string" ? hs.emblem.trim() : "";
  return EMBLEM_OPTIONS.includes(raw) ? raw : DEFAULT_EMBLEM;
}

function accentEntry(hex) {
  const norm = typeof hex === "string" ? hex.trim().toLowerCase() : "";
  return ACCENT_PALETTE.find((c) => c.hex === norm) || ACCENT_PALETTE[0];
}

function homesteadTitle(hs = state.homestead, fallback = "Your Homestead") {
  const name = (hs && hs.display_name) || fallback;
  return `${homesteadEmblem(hs)} ${name}`;
}

function applyTheme(hs = state.homestead) {
  const entry = accentEntry(hs && hs.accent_color);
  const root = document.documentElement;
  const scheme = getColorScheme();
  if (scheme === "light" || scheme === "dark") {
    root.setAttribute("data-theme", scheme);
  } else {
    root.removeAttribute("data-theme");
  }
  const dark = isDarkActive();
  root.style.setProperty("--accent", dark ? entry.dark : entry.hex);
  root.style.setProperty("--accent-ink", dark ? entry.darkInk : entry.ink);
  root.style.setProperty("--accent-soft", dark ? entry.darkSoft : entry.soft);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", dark ? "#141816" : entry.hex);
  const titleText = homesteadTitle(hs, "Homestead");
  const brand = $("#brand-name");
  if (brand && hs) brand.textContent = titleText;
  const mobileBrand = $("#mobile-brand-name");
  if (mobileBrand && hs) mobileBrand.textContent = titleText;
}

if (window.matchMedia) {
  const mq = window.matchMedia("(prefers-color-scheme: dark)");
  const onChange = () => { if (getColorScheme() === "system") applyTheme(state.homestead); };
  if (mq.addEventListener) mq.addEventListener("change", onChange);
}

function appearancePicker({ initialEmblem, initialAccent, onChange, showThemeMode = false }) {
  let selectedEmblem = EMBLEM_OPTIONS.includes(initialEmblem) ? initialEmblem : DEFAULT_EMBLEM;
  let selectedAccent = accentEntry(initialAccent).hex;
  let selectedScheme = getColorScheme();
  const emblemRow = h("div", { class: "emblem-pills", role: "radiogroup", "aria-label": "Homestead emblem" });
  const colorRow = h("div", { class: "color-swatches", role: "radiogroup", "aria-label": "Accent color" });
  const schemeRow = showThemeMode ? h("div", { class: "tabs", role: "radiogroup", "aria-label": "Color mode" }) : null;

  const render = () => {
    emblemRow.replaceChildren(
      ...EMBLEM_OPTIONS.map((em) => h("button", {
        type: "button",
        class: `emblem-pill${em === selectedEmblem ? " active" : ""}`,
        "aria-pressed": em === selectedEmblem ? "true" : "false",
        "aria-label": `Choose emblem ${em}`,
        onclick: () => {
          selectedEmblem = em;
          render();
          if (onChange) onChange({ emblem: selectedEmblem, accent_color: selectedAccent });
        },
      }, em)),
    );
    colorRow.replaceChildren(
      ...ACCENT_PALETTE.map((c) => h("button", {
        type: "button",
        class: `color-swatch${c.hex === selectedAccent ? " active" : ""}`,
        "aria-pressed": c.hex === selectedAccent ? "true" : "false",
        onclick: () => {
          selectedAccent = c.hex;
          render();
          if (onChange) onChange({ emblem: selectedEmblem, accent_color: selectedAccent });
        },
      }, h("span", { class: "swatch-dot", style: `background: ${c.hex}`, "aria-hidden": "true" }), c.label)),
    );
    if (schemeRow) {
      schemeRow.replaceChildren(
        ...[["system", "Auto"], ["light", "Light"], ["dark", "Dark"]].map(([val, lbl]) => h("button", {
          type: "button",
          class: `tab-btn${selectedScheme === val ? " active" : ""}`,
          "aria-pressed": selectedScheme === val ? "true" : "false",
          onclick: () => {
            selectedScheme = val;
            setColorScheme(val);
            render();
          },
        }, lbl)),
      );
    }
  };
  render();

  return {
    el: h("div", {},
      h("p", { class: "muted", style: "margin: 8px 0 4px; font-weight: 600; font-size: 13px" }, "Home emblem"),
      emblemRow,
      h("p", { class: "muted", style: "margin: 8px 0 4px; font-weight: 600; font-size: 13px" }, "Accent color"),
      colorRow,
      schemeRow ? h("p", { class: "muted", style: "margin: 12px 0 4px; font-weight: 600; font-size: 13px" }, "Theme mode (this device)") : null,
      schemeRow),
    value: () => ({ emblem: selectedEmblem, accent_color: selectedAccent }),
  };
}

function wishForAppCard({ source = "wizard", onWishCreated } = {}) {
  const wishIn = h("input", {
    type: "text",
    placeholder: "Missing something? Describe an app you wish you had, like 'Track our dog's meds'",
    autocomplete: "off",
  });
  const wishOut = h("div");
  const form = h("form", {
    class: "card wish-card",
    onsubmit: async (ev) => {
      ev.preventDefault();
      const text = wishIn.value.trim();
      if (!text) {
        wishOut.replaceChildren(h("p", { class: "muted", style: "margin: 8px 0 0" }, "Type a short idea for an app first."));
        return;
      }
      wishOut.replaceChildren(h("p", { class: "muted", style: "margin: 8px 0 0" }, "Saving wish…"));
      try {
        const created = await api("POST", "agent-tasks", {
          kind: "build_app",
          title: text,
          detail: text,
          context: { source },
        });
        wishIn.value = "";
        if (onWishCreated) onWishCreated(created);
        wishOut.replaceChildren(
          h("div", { class: "banner", style: "margin-top: 10px" },
            h("div", {},
              h("span", { class: "pill open", style: "margin-right: 8px" }, "Added to your AI assistant's wishlist"),
              h("strong", {}, created.title)),
            h("button", {
              type: "button",
              onclick: (e) => copy(promptForAgentTask(created), e.currentTarget),
            }, "Copy prompt for your AI assistant")),
        );
      } catch (e) {
        wishOut.replaceChildren(errorBox(e));
      }
    },
  },
    h("h2", { style: "margin-top: 0" }, "Wish for an app"),
    h("p", { class: "muted", style: "margin-top: 0" }, "Tell your AI assistant what you'd love for your Homestead. No API key needed — just paste the prompt whenever you're ready."),
    h("div", { class: "wish-row" },
      wishIn,
      h("button", { type: "submit", class: "primary" }, "Save wish")),
    wishOut);
  return form;
}

// ---------- onboarding live polling ----------

let onboardingPollTimer = null;
let onboardingPollController = null;

function stopOnboardingPoll() {
  if (onboardingPollTimer !== null) {
    clearInterval(onboardingPollTimer);
    onboardingPollTimer = null;
  }
  if (onboardingPollController) {
    onboardingPollController.abort();
    onboardingPollController = null;
  }
}

// ---------- state ----------

const state = { homestead: null, me: null, types: [], localKey: null };

function takeFragment() {
  const params = new URLSearchParams(location.hash.slice(1));
  const out = { setup: params.get("setup"), local: params.get("local") };
  if (out.setup || out.local) history.replaceState(null, "", location.pathname + "#/");
  return out;
}

async function boot() {
  const frag = takeFragment();
  try {
    state.homestead = await api("GET", "homestead");
    applyTheme(state.homestead);
  } catch (e) {
    show(h("div", { class: "center" }, h("h1", {}, "Your Homestead isn't answering"), errorBox(e)));
    return;
  }
  state.localKey = frag.local;
  if (!state.homestead.setup_complete) return setupView(frag.setup);
  if (frag.local) {
    try {
      await api("POST", "sessions:localSignIn", { key: frag.local });
    } catch {
      // Fall through to the sign-in screen.
    }
  }
  try {
    state.me = await api("GET", "sessions/current");
  } catch {
    return signInView();
  }
  await start();
}

function safeSignInNext(hash) {
  const m = hash.match(/^#\/signin\?next=(.+)$/);
  if (!m) return null;
  let next;
  try { next = decodeURIComponent(m[1]); } catch { return null; }
  if (/^(?:\/sandboxes\/[a-z0-9-]+)?\/v1\/(?:apps\/[a-z0-9-]+:authorizePage(?:\?[^#\s]*)?|shares\/[a-z0-9-]+:open)$/.test(next)) {
    return next;
  }
  return null;
}

async function start() {
  applyTheme(state.homestead);
  document.title = state.homestead.display_name || "Your Homestead";
  const authorizing = location.hash.match(/^#\/authorize\/([a-z0-9]+)$/);
  if (authorizing) {
    // Members may connect agents too; this page is all they need here.
    try {
      await authorizeView(authorizing[1]);
    } catch (e) {
      show(h("div", { class: "center" }, h("h1", {}, "Can't connect"), errorBox(e)));
    }
    return;
  }
  const next = safeSignInNext(location.hash);
  if (next) {
    location.replace(next);
    return;
  }
  if (state.me.role === "member") return memberView();
  if (state.me.role === "guest") return guestView();
  if (state.me.role !== "admin") {
    show(
      h("div", { class: "center" },
        h("h1", {}, "This is for admins"),
        h("p", {}, "The admins of your Homestead run it from here. Your apps work as usual."),
        h("button", { onclick: action(async () => { await api("POST", "sessions:signOut", {}); location.reload(); }) }, "Sign out")),
    );
    return;
  }
  await refreshTypes();
  $("#brand-name").textContent = homesteadTitle(state.homestead, "Homestead");
  const mobileBrand = $("#mobile-brand-name");
  if (mobileBrand) mobileBrand.textContent = homesteadTitle(state.homestead, "Homestead");
  $("#nav").hidden = false;
  const mobileBar = $("#mobile-bar");
  if (mobileBar) mobileBar.hidden = false;
  $("#sign-out").onclick = action(async () => {
    stopOnboardingPoll();
    stopPairingPoll();
    stopLiveSync();
    await api("POST", "sessions:signOut", {});
    location.reload();
  });
  if (!state.started) {
    state.started = true;
    initMobileDrawer();
    initCommandPalette();
    window.addEventListener("hashchange", () => {
      stopOnboardingPoll();
      closeMobileDrawer();
      route();
    });
    refreshBadges();
    setInterval(refreshBadges, 30000);
    startPairingPoll();
    startLiveSync();
  }
  if (wizardIsActive() && (!location.hash || location.hash === "#" || location.hash === "#/")) {
    location.hash = "#/welcome";
  }
  route();
}

let pairingPollTimer = null;
let pairingPeopleCache = null;

function stopPairingPoll() {
  if (pairingPollTimer) {
    clearInterval(pairingPollTimer);
    pairingPollTimer = null;
  }
  const bar = document.getElementById("pairing-bar");
  if (bar) {
    bar.replaceChildren();
    bar.hidden = true;
  }
}

function pairingBarHost() {
  let bar = document.getElementById("pairing-bar");
  if (!bar) {
    bar = h("div", { id: "pairing-bar", class: "pairing-bar", role: "region", "aria-label": "Device sign-in requests", hidden: true });
    document.body.prepend(bar);
  }
  return bar;
}

let pairingDrafts = {};

async function refreshPairings() {
  if (document.hidden || !state.me || state.me.role !== "admin") return;
  let data;
  try {
    data = await api("GET", "device-pairings");
  } catch {
    return;
  }
  const pending = (data && data.results) || [];
  const bar = pairingBarHost();
  if (!pending.length) {
    pairingDrafts = {};
    bar.replaceChildren();
    bar.hidden = true;
    return;
  }
  // Avoid clobbering active typing while the admin is entering a 6-digit code.
  if (document.activeElement && bar.contains(document.activeElement)) {
    return;
  }
  if (!pairingPeopleCache) {
    try {
      const p = await api("GET", "people");
      pairingPeopleCache = (p && p.results) || [];
    } catch {
      pairingPeopleCache = [];
    }
  }
  const myPrincipal = (state.me && state.me.principal) || "";
  const rows = pending.map((req) => {
    const sel = h("select", { "aria-label": `Approve ${req.device_name || "device"} as` });
    const people = pairingPeopleCache && pairingPeopleCache.length
      ? pairingPeopleCache
      : [{ path: myPrincipal, display_name: (state.me && state.me.display_name) || "Me" }];
    for (const person of people) {
      const pPath = person.path || `people/${person.id}`;
      const opt = h("option", { value: pPath }, person.display_name || pPath);
      if (pPath === myPrincipal) opt.selected = true;
      sel.append(opt);
    }
    const codeIn = h("input", {
      type: "text",
      inputmode: "numeric",
      autocomplete: "off",
      placeholder: "6-digit code",
      "aria-label": "Enter the 6-digit code shown on the device",
      value: pairingDrafts[req.id] || "",
      style: "width: 140px; min-height: 38px",
      oninput: (ev) => { pairingDrafts[req.id] = ev.target.value; },
    });
    const errOut = h("div");
    return h(
      "div",
      { class: "pairing-bar-row" },
      h("div", { class: "row" },
        h("strong", {}, "Device on Home Wi-Fi wants to sign in:"),
        h("span", { class: "muted" }, `${req.device_name || "Browser"} — enter the 6-digit code shown on its screen`)),
      h("div", { class: "row" },
        codeIn,
        sel,
        h("button", {
          type: "button",
          class: "primary",
          onclick: action(async () => {
            errOut.replaceChildren();
            try {
              await api("POST", `device-pairings/${req.id}:approve`, {
                code: codeIn.value.trim(),
                person: sel.value,
              });
              delete pairingDrafts[req.id];
              await refreshPairings();
            } catch (e) {
              errOut.replaceChildren(errorBox(e));
            }
          }),
        }, "Approve"),
        h("button", {
          type: "button",
          class: "danger",
          onclick: action(async () => {
            await api("POST", `device-pairings/${req.id}:deny`, {});
            delete pairingDrafts[req.id];
            await refreshPairings();
          }),
        }, "Deny"),
        errOut),
    );
  });
  bar.replaceChildren(...rows);
  bar.hidden = false;
}

function startPairingPoll() {
  stopPairingPoll();
  refreshPairings();
  pairingPollTimer = setInterval(refreshPairings, 4000);
}

function closeMobileDrawer() {
  const nav = $("#nav");
  const backdrop = $("#nav-backdrop");
  const toggle = $("#nav-toggle");
  if (nav) nav.classList.remove("drawer-open");
  if (backdrop) backdrop.hidden = true;
  if (toggle) toggle.setAttribute("aria-expanded", "false");
}

function initMobileDrawer() {
  const nav = $("#nav");
  const backdrop = $("#nav-backdrop");
  const toggle = $("#nav-toggle");
  if (!nav || !toggle) return;
  toggle.addEventListener("click", () => {
    const open = nav.classList.toggle("drawer-open");
    if (backdrop) backdrop.hidden = !open;
    toggle.setAttribute("aria-expanded", open ? "true" : "false");
  });
  if (backdrop) backdrop.addEventListener("click", closeMobileDrawer);
  nav.addEventListener("click", (ev) => {
    if (ev.target && ev.target.closest("a")) closeMobileDrawer();
  });
}

let liveSyncController = null;
state.recentActivity = [];

function stopLiveSync() {
  if (liveSyncController) {
    liveSyncController.abort();
    liveSyncController = null;
  }
}

function startLiveSync() {
  stopLiveSync();
  if (!state.me || state.me.role !== "admin") return;
  const ctrl = new AbortController();
  liveSyncController = ctrl;
  (async () => {
    let cursor = null;
    try {
      const init = await fetch("/v1/changes", {
        credentials: "same-origin",
        headers: { "X-Homestead-Request": "1" },
        signal: ctrl.signal,
      });
      if (init.ok) {
        const d = await init.json();
        cursor = d && d.next_cursor ? d.next_cursor : null;
      }
    } catch {
      return;
    }
    while (!ctrl.signal.aborted && cursor !== null) {
      if (document.hidden) {
        await new Promise((r) => setTimeout(r, 3000));
        continue;
      }
      try {
        const res = await fetch(`/v1/changes?since=${encodeURIComponent(cursor)}&wait=25`, {
          credentials: "same-origin",
          headers: { "X-Homestead-Request": "1" },
          signal: ctrl.signal,
        });
        if (!res.ok) {
          await new Promise((r) => setTimeout(r, 5000));
          continue;
        }
        const page = await res.json();
        if (page && page.next_cursor) cursor = page.next_cursor;
        const changes = (page && page.results) || [];
        if (changes.length) {
          const dot = $("#status-dot");
          if (dot) {
            dot.classList.remove("live-pulse");
            void dot.offsetWidth;
            dot.classList.add("live-pulse");
          }
          for (const ch of changes) {
            state.recentActivity.unshift({
              collection: ch.collection || "",
              id: ch.id || "",
              kind: ch.remove ? "removed" : "updated",
              time: new Date().toISOString(),
            });
          }
          if (state.recentActivity.length > 12) state.recentActivity.length = 12;
          refreshBadges();
          const last = changes[changes.length - 1];
          const collLabel = last && last.collection ? words(last.collection) : "data";
          toast(
            changes.length === 1
              ? `Updated ${collLabel}`
              : `${changes.length} household updates received`,
            { duration: 2800 },
          );
        }
      } catch {
        if (ctrl.signal.aborted) break;
        await new Promise((r) => setTimeout(r, 5000));
      }
    }
  })();
}

let cmdPaletteApps = [];

async function openCommandPalette() {
  const dlg = $("#cmd-palette");
  const input = $("#cmd-input");
  const list = $("#cmd-list");
  if (!dlg || !input || !list) return;
  closeMobileDrawer();
  try {
    const res = await api("GET", "apps").catch(() => ({ results: [] }));
    cmdPaletteApps = (res.results || []).filter((a) => a.has_pages && a.url);
  } catch {
    cmdPaletteApps = [];
  }
  input.value = "";
  let selectedIdx = 0;

  const buildItems = (q) => {
    const query = q.trim().toLowerCase();
    const items = [];
    for (const a of cmdPaletteApps) {
      items.push({
        label: a.display_name || a.id,
        sub: "Open app",
        icon: "🚀",
        run: () => window.open(a.url, "_blank", "noopener"),
      });
    }
    items.push(
      { label: "Home", sub: "Dashboard", icon: "🏡", run: () => { location.hash = "#/"; } },
      { label: "Apps & Catalog", sub: "Install or manage apps", icon: "🧩", run: () => { location.hash = "#/apps"; } },
      { label: "Wish for an app", sub: "Ask your AI assistant to build an app", icon: "✨", run: () => { location.hash = "#/apps"; } },
      { label: "People and sharing", sub: "Invite family or guests", icon: "👥", run: () => { location.hash = "#/people"; } },
      { label: "Proposals", sub: "Review suggested changes", icon: "📥", run: () => { location.hash = "#/proposals"; } },
      { label: "Messages to send", sub: "Outbox", icon: "✉️", run: () => { location.hash = "#/outbox"; } },
      { label: "Settings", sub: "Appearance, backups, AI & security", icon: "⚙️", run: () => { location.hash = "#/settings"; } },
      { label: "Front door & remote access", sub: "Reach your Homestead away from home", icon: "🚪", run: () => { location.hash = "#/front-door"; } },
      {
        label: isDarkActive() ? "Switch to Light Mode" : "Switch to Dark Mode",
        sub: "Theme for this device",
        icon: isDarkActive() ? "☀️" : "🌙",
        run: () => {
          setColorScheme(isDarkActive() ? "light" : "dark");
          toast(isDarkActive() ? "Dark mode enabled" : "Light mode enabled", { duration: 2000 });
        },
      },
    );
    for (const t of state.types || []) {
      items.push({
        label: title(t.name),
        sub: "Your data",
        icon: collectionIcon(t.name),
        run: () => { location.hash = `#/c/${t.name}`; },
      });
    }
    if (!query) return items.slice(0, 14);
    return items.filter((it) => `${it.label} ${it.sub}`.toLowerCase().includes(query)).slice(0, 14);
  };

  let current = buildItems("");
  const renderList = () => {
    if (selectedIdx >= current.length) selectedIdx = Math.max(0, current.length - 1);
    if (!current.length) {
      list.replaceChildren(h("p", { class: "muted", style: "padding: 14px 12px; margin: 0" }, "No matching apps, data, or actions."));
      return;
    }
    list.replaceChildren(
      ...current.map((it, idx) => h("button", {
        type: "button",
        class: `cmd-item${idx === selectedIdx ? " selected" : ""}`,
        role: "option",
        "aria-selected": idx === selectedIdx ? "true" : "false",
        onclick: () => { dlg.close(); it.run(); },
      },
        h("span", { class: "nav-label" }, h("span", { "aria-hidden": "true" }, it.icon), h("span", {}, it.label)),
        h("span", { class: "cmd-item-sub" }, it.sub))),
    );
  };

  input.oninput = () => {
    selectedIdx = 0;
    current = buildItems(input.value);
    renderList();
  };
  input.onkeydown = (ev) => {
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      selectedIdx = Math.min(current.length - 1, selectedIdx + 1);
      renderList();
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      selectedIdx = Math.max(0, selectedIdx - 1);
      renderList();
    } else if (ev.key === "Enter" && current[selectedIdx]) {
      ev.preventDefault();
      const chosen = current[selectedIdx];
      dlg.close();
      chosen.run();
    }
  };
  renderList();
  if (!dlg.open) dlg.showModal();
  input.focus();
}

function initCommandPalette() {
  const trigger = $("#cmd-trigger");
  const mobileBtn = $("#mobile-cmd-btn");
  const dlg = $("#cmd-palette");
  if (trigger) trigger.addEventListener("click", openCommandPalette);
  if (mobileBtn) mobileBtn.addEventListener("click", openCommandPalette);
  if (dlg) {
    dlg.addEventListener("click", (ev) => {
      if (ev.target === dlg) dlg.close();
    });
  }
  window.addEventListener("keydown", (ev) => {
    if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "k") {
      if (!state.me || state.me.role !== "admin") return;
      ev.preventDefault();
      if (dlg && dlg.open) dlg.close();
      else openCommandPalette();
    }
  });
}

function renderCollectionNav() {
  const nav = $("#nav-collections");
  if (!nav) return;
  const path = location.hash.slice(1) || "/";
  nav.replaceChildren(
    ...state.types
      .filter((t) => t.name !== "people")
      .map((t) => {
        const href = `#/c/${t.name}`;
        const active = path === `/c/${t.name}` || path.startsWith(`/c/${t.name}/`);
        return h("a", { href, class: active ? "active" : null },
          h("span", { class: "nav-label" },
            h("span", { "aria-hidden": "true" }, collectionIcon(t.name)),
            h("span", {}, title(t.name))));
      }),
  );
}

async function refreshTypes() {
  try {
    const res = await api("GET", "types");
    state.types = res.results || [];
    renderCollectionNav();
  } catch {
    // Keep existing types if refresh fails.
  }
}

async function refreshBadges() {
  try {
    const s = await api("GET", "homestead/stats");
    badge("#nav-proposals", s.open_proposals);
    badge("#nav-outbox", s.pending_notifications);
    $("#status-text").textContent = "Online";
  } catch (e) {
    if (e && (e.status === 401 || e.status === 403)) {
      $("#status-text").textContent = "Online";
      return;
    }
    $("#status-text").textContent = "Can't reach your Homestead";
  }
}

function badge(sel, n) {
  const el = $(sel);
  el.hidden = !n;
  el.textContent = n || "";
}

const routes = [
  [/^\/$/, homeView],
  [/^\/welcome$/, welcomeView],
  [/^\/c\/([a-z_-]+)$/, collectionView],
  [/^\/r\/([a-z_-]+)\/([a-z0-9-]+)$/, recordView],
  [/^\/people$/, peopleView],
  [/^\/people\/([a-z0-9-]+)$/, personView],
  [/^\/apps$/, appsView],
  [/^\/apps\/([a-z0-9-]+)$/, appView],
  [/^\/studio(?:\?(.*))?$/, (q) => studioView(null, q)],
  [/^\/studio\/([a-z0-9-]+)(?:\?(.*))?$/, (id, q) => studioView(id, q)],
  [/^\/proposals$/, proposalsView],
  [/^\/proposals\/([a-z0-9-]+)$/, proposalView],
  [/^\/outbox$/, outboxView],
  [/^\/settings(?:\?(.*))?$/, settingsView],
  [/^\/front-door(?:\?(.*))?$/, frontDoorView],
];

async function route() {
  stopOnboardingPoll();
  const path = location.hash.slice(1) || "/";
  if (state.me && state.me.role === "admin") {
    const hideChrome = path === "/welcome";
    $("#nav").hidden = hideChrome;
    const mobileBar = $("#mobile-bar");
    if (mobileBar) mobileBar.hidden = hideChrome;
  }
  for (const a of document.querySelectorAll(".side a")) {
    const href = a.getAttribute("href").slice(1);
    a.classList.toggle("active", href === path || (href !== "/" && path.startsWith(href + "/")));
  }
  for (const [re, view] of routes) {
    const m = path.match(re);
    if (m) {
      show(skeletonView());
      try {
        await view(...m.slice(1));
      } catch (e) {
        if (e.status === 401) return signInView();
        show(h("h1", {}, "Something went wrong"), errorBox(e));
      }
      return;
    }
  }
  show(h("h1", {}, "Not found"), h("p", {}, h("a", { href: "#/" }, "Go home")));
}

// ---------- setup and sign-in ----------

function setupView(code) {
  const codeIn = h("input", { value: code || "", autocomplete: "off", required: true });
  const homeIn = h("input", { value: "", placeholder: "The Ellis Homestead", required: true });
  const nameIn = h("input", { value: "", placeholder: "Alex", required: true });
  const out = h("div");
  const form = h(
    "form",
    {
      class: "card",
      onsubmit: async (ev) => {
        ev.preventDefault();
        out.replaceChildren();
        try {
          await api("POST", "homestead:setup", {
            setup_code: codeIn.value.trim(),
            homestead_name: homeIn.value.trim(),
            admin_id: idFromName(nameIn.value),
            display_name: nameIn.value.trim(),
            set_cookie: true,
          });
          state.homestead = await api("GET", "homestead");
          state.me = await api("GET", "sessions/current");
          wizardSetDone(false);
          wizardSetStep(1);
          location.hash = "#/welcome";
          await start();
        } catch (e) {
          out.append(errorBox(e));
        }
      },
    },
    code ? null : label("Setup code", codeIn, "It was shown when your Homestead first started."),
    label("Name your Homestead", homeIn),
    label("Your name", nameIn, "You'll be its first admin."),
    h("div", { class: "row" }, h("button", { class: "primary", type: "submit" }, "Set up")),
    out,
  );
  show(h("div", { class: "center" },
    h("h1", {}, "Welcome"),
    h("p", { class: "muted" }, "Your family's data stays here, on this computer."),
    form,
    h("p", {}, "Moving from another computer? ", h("button", { class: "link", onclick: () => restoreView(code) }, "Restore a backup"))));
}

function restoreView(code) {
  const codeIn = h("input", { value: code || "", autocomplete: "off" });
  const fileIn = h("input", { type: "file", accept: ".hsbackup" });
  const keyIn = h("input", { autocomplete: "off", placeholder: "XXXX-XXXX-XXXX-…" });
  const out = h("div");
  show(h("div", { class: "center" },
    h("h1", {}, "Restore a backup"),
    h("p", { class: "muted" }, "Everything comes back: your data, files, apps, people and their sign-ins."),
    h("form", {
      class: "card",
      onsubmit: async (ev) => {
        ev.preventDefault();
        out.replaceChildren(h("p", { class: "muted" }, "Restoring…"));
        try {
          const file = fileIn.files[0];
          if (!file) throw new Error("Choose the backup file.");
          const res = await fetch("/v1/homestead:restore", {
            method: "POST",
            headers: { "X-Setup-Code": codeIn.value.trim(), "X-Recovery-Key": keyIn.value.trim(), "X-Homestead-Request": "1" },
            body: file,
          });
          const body = await res.json();
          if (!res.ok) throw new ApiError(res.status, body);
          if (state.localKey) await api("POST", "sessions:localSignIn", { key: state.localKey }).catch(() => {});
          location.hash = "#/";
          location.reload();
        } catch (e) {
          out.replaceChildren(errorBox(e));
        }
      },
    },
    code ? null : label("Setup code", codeIn),
    label("Backup file", fileIn),
    label("Recovery key", keyIn, "The key you wrote down when you set up your Homestead."),
    h("div", { class: "row" }, h("button", { class: "primary", type: "submit" }, "Restore"), h("button", { type: "button", onclick: () => setupView(code) }, "Back")),
    out)));
}

const WIZARD_STEP_KEY = "homestead.wizard.step";
const WIZARD_DONE_KEY = "homestead.wizard.done";
const WIZARD_STEPS = [
  { n: 1, label: "Make it yours" },
  { n: 2, label: "Pick your first apps" },
  { n: 3, label: "Connect & invite" },
  { n: 4, label: "Safety Net" },
];
const wizardState = {
  recoveryKey: null,
  recoveryConfirmed: false,
  displayName: "",
  emblem: DEFAULT_EMBLEM,
  accentColor: DEFAULT_ACCENT_COLOR,
  installedApps: [],
  wishes: [],
  members: [],
  joinedPeople: new Set(),
};

function wizardIsActive() {
  try {
    return localStorage.getItem(WIZARD_DONE_KEY) === "0";
  } catch {
    return false;
  }
}

function wizardGetStep() {
  try {
    const raw = Number(localStorage.getItem(WIZARD_STEP_KEY) || "1");
    if (Number.isInteger(raw) && raw >= 1 && raw <= WIZARD_STEPS.length) return raw;
  } catch { /* ignore */ }
  return 1;
}

function wizardSetStep(step) {
  const clamped = Math.max(1, Math.min(WIZARD_STEPS.length, Number(step) || 1));
  try { localStorage.setItem(WIZARD_STEP_KEY, String(clamped)); } catch { /* ignore */ }
  return clamped;
}

function wizardSetDone(done) {
  try {
    localStorage.setItem(WIZARD_DONE_KEY, done ? "1" : "0");
    if (done) localStorage.removeItem(WIZARD_STEP_KEY);
  } catch { /* ignore */ }
}

function wizardFinish() {
  stopOnboardingPoll();
  wizardSetDone(true);
  wizardState.recoveryKey = null;
  wizardState.recoveryConfirmed = false;
  wizardState.adminPhoneInvite = null;
  if (state.me && state.me.role === "admin") $("#nav").hidden = false;
  location.hash = "#/";
  if (state.started) route();
  else start();
}

function renderLauncherPreview(hostEl) {
  const accent = accentEntry(wizardState.accentColor).hex;
  const emblem = EMBLEM_OPTIONS.includes(wizardState.emblem) ? wizardState.emblem : DEFAULT_EMBLEM;
  const homeName = (wizardState.displayName || "").trim() || state.homestead?.display_name || "Your Homestead";
  const tiles = [
    ...wizardState.installedApps.map((app) => h("div", { class: "preview-tile" }, app.display_name || app.id)),
    ...wizardState.wishes.slice(0, 4).map((w) => h("div", { class: "preview-tile wish" }, `✨ ${w.title}`)),
  ];
  const members = wizardState.members || [];
  hostEl.replaceChildren(
    h("details", { class: "preview-collapsible", open: true },
      h("summary", {},
        h("span", {}, "Live Home Launcher preview"),
        h("span", { class: "muted" }, "Toggle")),
      h("div", { class: "launcher-preview" },
        h("div", { class: "preview-header", style: `background: ${accent}` },
          h("span", { class: "preview-emblem", "aria-hidden": "true" }, emblem),
          h("div", {},
            h("div", { class: "preview-title" }, homeName),
            h("div", { class: "preview-sub" }, "Your family's Home Launcher"))),
        h("div", { class: "preview-body" },
          h("div", {},
            h("p", { class: "preview-section-title" }, "Apps"),
            tiles.length
              ? h("div", { class: "preview-tiles" }, ...tiles)
              : h("p", { class: "muted", style: "margin: 0; font-size: 13px" }, "Your installed apps and wishes will appear here.")),
          h("div", {},
            h("p", { class: "preview-section-title" }, "Family"),
            members.length
              ? h("div", { class: "preview-members" },
                  ...members.map((m) => {
                    const personPath = m.path || `people/${m.id}`;
                    const joined = wizardState.joinedPeople.has(personPath);
                    return h("span", { class: `preview-member${joined ? " joined" : ""}` },
                      joined ? h("span", { class: "joined-dot", "aria-label": "Joined" }) : null,
                      m.display_name || m.id);
                  }))
              : h("p", { class: "muted", style: "margin: 0; font-size: 13px" }, "Family members will appear here."))))),
  );
}

async function hydrateWizardPreview() {
  wizardState.displayName = state.homestead?.display_name || "Your Homestead";
  wizardState.emblem = homesteadEmblem(state.homestead);
  wizardState.accentColor = accentEntry(state.homestead?.accent_color).hex;
  const [appsRes, peopleRes, tasksRes] = await Promise.all([
    api("GET", "apps").catch(() => ({ results: [] })),
    api("GET", "people?max_page_size=200").catch(() => ({ results: [] })),
    api("GET", "agent-tasks?state=open").catch(() => ({ agent_tasks: [] })),
  ]);
  wizardState.installedApps = Array.isArray(appsRes?.results) ? appsRes.results : [];
  wizardState.members = Array.isArray(peopleRes?.results) ? peopleRes.results : [];
  const tasks = Array.isArray(tasksRes?.agent_tasks) ? tasksRes.agent_tasks : (tasksRes?.results || []);
  wizardState.wishes = tasks.filter((t) => t.kind === "build_app");
}

async function welcomeView() {
  stopOnboardingPoll();
  $("#nav").hidden = true;
  await hydrateWizardPreview();
  const step = wizardGetStep();
  const goToStep = (next) => {
    stopOnboardingPoll();
    wizardSetStep(next);
    welcomeView();
  };
  const skipBtn = () => h("button", {
    type: "button",
    class: "link no-print",
    onclick: () => wizardFinish(),
  }, "Skip to Home");

  const previewHost = h("aside", { class: "launcher-preview-pane no-print", "aria-label": "Live Home Launcher preview" });
  const headingEl = h("h1", {}, `Welcome to ${homesteadTitle(state.homestead, "your Homestead")}`);
  const updatePreview = () => {
    headingEl.textContent = `Welcome to ${wizardState.emblem} ${(wizardState.displayName || "").trim() || "your Homestead"}`;
    renderLauncherPreview(previewHost);
  };
  updatePreview();

  const header = h(
    "div",
    { class: "wizard-head no-print" },
    h("div", {},
      headingEl,
      h("p", { class: "muted", style: "margin: 0" }, `Step ${step} of ${WIZARD_STEPS.length} — everything here is optional and can be changed anytime.`)),
    skipBtn(),
  );

  const stepper = h(
    "div",
    { class: "wizard-steps no-print" },
    ...WIZARD_STEPS.map((s) => h("button", {
      type: "button",
      class: `wizard-step${s.n === step ? " active" : s.n < step ? " done" : ""}`,
      onclick: () => goToStep(s.n),
    }, `${s.n}. ${s.label}`)),
  );

  let body;
  if (step === 1) {
    body = await wizardStepPersonalize(goToStep, updatePreview);
  } else if (step === 2) {
    body = await wizardStepApps(goToStep, updatePreview);
  } else if (step === 3) {
    body = await wizardStepFamily(goToStep, updatePreview);
  } else {
    body = await wizardStepSafetyNet(goToStep);
  }

  show(
    h("div", { class: "wizard-wrap" },
      header,
      stepper,
      h("div", { class: "wizard-layout" },
        h("div", { class: "wizard-main" }, body),
        previewHost)),
  );
}

async function wizardStepPersonalize(goToStep, updatePreview) {
  const nameIn = h("input", {
    value: wizardState.displayName || state.homestead?.display_name || "",
    placeholder: "The Ellis Homestead",
    maxlength: "80",
  });
  const saveOut = h("div");

  const persistAppearance = async (fields) => {
    saveOut.replaceChildren();
    const updated = await api("PATCH", "homestead", fields);
    state.homestead = updated;
    wizardState.displayName = updated.display_name || wizardState.displayName;
    wizardState.emblem = homesteadEmblem(updated);
    wizardState.accentColor = accentEntry(updated.accent_color).hex;
    document.title = updated.display_name || "Your Homestead";
    applyTheme(updated);
    updatePreview();
  };

  nameIn.addEventListener("input", () => {
    wizardState.displayName = nameIn.value.trim() || state.homestead?.display_name || "Your Homestead";
    updatePreview();
  });

  const picker = appearancePicker({
    initialEmblem: wizardState.emblem,
    initialAccent: wizardState.accentColor,
    onChange: async ({ emblem, accent_color }) => {
      wizardState.emblem = emblem;
      wizardState.accentColor = accent_color;
      applyTheme({ ...state.homestead, display_name: wizardState.displayName, emblem, accent_color });
      updatePreview();
      try {
        await persistAppearance({ emblem, accent_color });
      } catch (e) {
        saveOut.replaceChildren(errorBox(e));
      }
    },
  });

  return h(
    "div",
    {},
    h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Make it yours"),
      h("p", { class: "muted" }, "Give your Homestead a name, home emblem, and accent color. Your family will see it on the Home Launcher, phone icon, and invite pages."),
      label("Homestead name", nameIn),
      picker.el,
      saveOut),
    h("div", { class: "wizard-footer no-print" },
      h("button", { type: "button", class: "link", onclick: () => wizardFinish() }, "Skip to Home"),
      h("button", {
        type: "button",
        class: "primary",
        onclick: action(async () => {
          const picked = picker.value();
          const trimmedName = nameIn.value.trim();
          const body = { emblem: picked.emblem, accent_color: picked.accent_color };
          if (trimmedName) body.display_name = trimmedName;
          await persistAppearance(body);
          goToStep(2);
        }),
      }, "Next: Pick your first apps")),
  );
}

async function wizardStepApps(goToStep, updatePreview) {
  const [registryRes, examplesRes, appsRes] = await Promise.all([
    api("GET", "registry").catch(() => null),
    api("GET", "examples").catch(() => ({ results: [] })),
    api("GET", "apps").catch(() => ({ results: [] })),
  ]);
  const installedById = new Map((appsRes.results || []).map((a) => [a.id, a]));
  wizardState.installedApps = Array.from(installedById.values());
  updatePreview();

  const offline = !registryRes || Boolean(registryRes.offline);
  let catalog = Array.isArray(registryRes?.apps) && registryRes.apps.length
    ? registryRes.apps
    : (examplesRes.results || []).map((ex) => ({
        id: ex.id,
        kind: "bundle",
        display_name: ex.display_name,
        summary: ex.description || "",
        collections: ex.collections || [],
        _fallbackExample: true,
      }));
  if (!catalog.length) catalog = [];

  const statusOut = h("div");
  const grid = h("div", { class: "app-grid" });

  const renderCards = () => {
    grid.replaceChildren(
      ...catalog.map((item) => {
        const installed = installedById.get(item.id);
        const isNative = item.kind === "native";
        const colls = Array.isArray(item.collections) ? item.collections : [];
        let cta;
        if (isNative) {
          const href = item.links?.homepage || item.links?.ios || item.links?.android || "";
          cta = href
            ? h("a", { class: "button", href, target: "_blank", rel: "noopener noreferrer" }, "Get phone app ↗")
            : h("span", { class: "muted" }, "Phone app");
        } else if (installed) {
          cta = h("div", { class: "row", style: "margin-top: 0" },
            h("span", { class: "check-done" }, "✓ Installed"),
            installed.has_pages && installed.url
              ? h("a", { class: "button", href: installed.url, target: "_blank", rel: "noopener" }, "Open")
              : null);
        } else {
          cta = h("button", {
            type: "button",
            class: "primary",
            onclick: action(async () => {
              statusOut.replaceChildren();
              let installedApp;
              if (item._fallbackExample) {
                installedApp = await api("POST", "apps:installExample", { id: item.id });
              } else {
                installedApp = await api("POST", `registry/${encodeURIComponent(item.id)}:install`, {});
              }
              await refreshTypes();
              const record = installedApp || { id: item.id, display_name: item.display_name || item.id };
              installedById.set(item.id, record);
              wizardState.installedApps = Array.from(installedById.values());
              renderCards();
              updatePreview();
            }),
          }, "Install");
        }
        return h("div", { class: "app-card" },
          h("div", {},
            h("div", { class: "app-card-head" },
              h("span", { class: "app-title" }, item.display_name || item.id),
              h("span", { class: "pill" }, isNative ? "Phone app" : "Web app")),
            item.summary ? h("p", { class: "muted", style: "margin-top: 4px" }, item.summary) : null,
            colls.length ? h("p", { class: "muted", style: "margin-top: 6px; font-size: 13px" }, `Data: ${colls.join(", ")}`) : null),
          cta);
      }),
    );
  };
  renderCards();

  return h(
    "div",
    {},
    h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Pick your first apps"),
      h("p", { class: "muted" }, "Install a couple of useful apps so your Homestead feels ready the moment your family joins. You can add or remove apps anytime."),
      offline ? h("p", { class: "banner", style: "margin-bottom: 12px" }, "Showing built-in apps you can install offline right now.") : null,
      catalog.length ? grid : h("p", { class: "muted" }, "No apps available right now — you can browse or install apps anytime under Apps."),
      statusOut),
    wishForAppCard({
      source: "wizard",
      onWishCreated: (task) => {
        wizardState.wishes = [task, ...(wizardState.wishes || [])];
        updatePreview();
      },
    }),
    h("div", { class: "wizard-footer no-print" },
      h("div", { class: "row", style: "margin-top: 0" },
        h("button", { type: "button", onclick: () => goToStep(1) }, "← Back"),
        h("button", { type: "button", class: "link", onclick: () => wizardFinish() }, "Skip to Home")),
      h("button", { type: "button", class: "primary", onclick: () => goToStep(3) }, "Next: Connect phones & invite family")),
  );
}

async function wizardStepFamily(goToStep, updatePreview) {
  const [freshHome, ts, peopleRes, connectCode, baseline] = await Promise.all([
    api("GET", "homestead").catch(() => state.homestead),
    api("GET", "homestead/tailscale").catch(() => null),
    api("GET", "people?max_page_size=200").catch(() => ({ results: [] })),
    api("GET", "homestead:connectCode").catch(() => null),
    api("GET", "homestead/onboarding-events").catch(() => ({ session_count: 0, recent_sessions: [], invites: [] })),
  ]);
  if (freshHome) state.homestead = freshHome;

  const baselineSessionIds = new Set((baseline?.recent_sessions || []).map((s) => s.id));
  const baselineInviteClaims = new Map((baseline?.invites || []).map((i) => [i.id, Number(i.claimed_devices || 0)]));
  const trackedInvites = new Map();
  let phoneCelebrated = false;

  const adminPhoneCard = h("div", { class: "card" });
  const adminQrOut = h("div");
  const mePerson = state.me?.principal || "";

  let adminInvite = wizardState.adminPhoneInvite || null;
  if (!adminInvite && mePerson) {
    adminInvite = await api("POST", "invites", { person: mePerson }).catch(() => null);
    if (adminInvite) wizardState.adminPhoneInvite = adminInvite;
  }

  const renderAdminPhoneCard = (connectedSession) => {
    if (connectedSession) {
      adminPhoneCard.className = "celebrate-card";
      adminPhoneCard.replaceChildren(
        h("span", { class: "celebrate-badge" }, "✓ Connected"),
        h("h2", { style: "margin: 4px 0 6px" }, "Your phone is connected!"),
        h("p", { style: "margin: 0" }, `${connectedSession.display_name || "Your new device"} just signed in to ${state.homestead.display_name || "your Homestead"}.`),
      );
      return;
    }
    const useLan = connectCode && !connectCode.phones_can_reach && connectCode.lan_svg && connectCode.lan_url;
    const qrSvg = connectCode ? (useLan ? connectCode.lan_svg : connectCode.svg) : null;
    const qrUrl = connectCode ? (useLan ? connectCode.lan_url : connectCode.url) : state.homestead.lan_origin || "";
    adminPhoneCard.className = "card";
    if (adminInvite) {
      adminPhoneCard.replaceChildren(
        h("h2", { style: "margin-top: 0" }, "Connect your phone"),
        h("p", { class: "muted", style: "margin-top: 0" }, useLan
          ? "On your home Wi-Fi, scan this personal QR code on your phone to sign in right away (no password needed)."
          : "Scan this personal QR code on your phone to sign in right away (no password needed)."),
        inviteCard(adminInvite, { recipientName: state.me?.display_name || "you" }),
        qrUrl
          ? h("details", { style: "margin-top: 10px" },
              h("summary", { class: "muted" }, "Or open the address directly"),
              h("pre", {}, qrUrl))
          : null,
        adminQrOut,
      );
      return;
    }
    adminPhoneCard.replaceChildren(
      h("h2", { style: "margin-top: 0" }, "Connect your phone"),
      qrSvg
        ? h("div", { class: "qr-wrap" },
            qrNode(qrSvg),
            h("div", { style: "flex: 1 1 220px; min-width: 0" },
              h("p", { style: "margin-top: 0" }, useLan
                ? "On your home Wi-Fi, scan this QR code on your phone to connect right now."
                : "Scan this QR code on your phone to connect to your Homestead."),
              qrUrl ? h("pre", {}, qrUrl) : null))
        : h("p", { class: "muted" }, state.homestead.lan_origin
            ? `Home Wi-Fi is ready at ${state.homestead.lan_origin}.`
            : "Phones on your home Wi-Fi can connect as soon as your Homestead is reachable on your local network."),
      adminQrOut,
    );
  };
  renderAdminPhoneCard(null);

  const accessOut = h("div");
  const tsActive = Boolean(state.homestead.tailscale_origin || (ts && ts.active));
  const tsReady = Boolean(ts && ts.running && ts.origin && !tsActive);
  const relayUriIn = h("input", { placeholder: "homestead-relay://front.example:7835?fp=…", autocomplete: "off" });
  const defaultSlug = idFromName(state.homestead.display_name || "home").replace(/^the-/, "").replace(/-homestead$/, "").slice(0, 30) || "home";
  const relayNameIn = h("input", { value: defaultSlug });

  let peopleList = Array.isArray(peopleRes.results) ? [...peopleRes.results] : [];
  wizardState.members = peopleList;
  updatePreview();

  const peopleWrap = h("div");
  const renderPeople = () => {
    peopleWrap.replaceChildren(
      peopleList.length
        ? h("p", { class: "muted", style: "margin-bottom: 0" }, `In your Homestead: ${peopleList.map((p) => p.display_name).join(", ")}.`)
        : null,
    );
  };
  renderPeople();

  const personNameIn = h("input", { placeholder: "June", required: true });
  const personRoleIn = h("select", {},
    h("option", { value: "member" }, "Family member (lives here)"),
    h("option", { value: "admin" }, "Admin (runs your Homestead)"),
    h("option", { value: "guest" }, "Guest (sees only what's shared)"));
  const inviteOut = h("div");

  const pollOnboardingOnce = async () => {
    if (onboardingPollController) onboardingPollController.abort();
    const controller = new AbortController();
    onboardingPollController = controller;
    try {
      const res = await fetch("/v1/homestead/onboarding-events", {
        credentials: "same-origin",
        headers: { "X-Homestead-Request": "1" },
        signal: controller.signal,
      });
      if (!res.ok) return;
      const ev = await res.json();
      const homeName = state.homestead?.display_name || "your Homestead";
      const claimedTrackedInviteIds = new Set();

      for (const inv of ev.invites || []) {
        const tracked = trackedInvites.get(inv.id);
        if (!tracked) continue;
        const baseCount = baselineInviteClaims.get(inv.id) || 0;
        if (Number(inv.claimed_devices || 0) > baseCount) {
          claimedTrackedInviteIds.add(inv.id);
          if (!tracked.celebrated) {
            tracked.celebrated = true;
            tracked.slot.replaceChildren(
              h("div", { class: "celebrate-card" },
                h("span", { class: "celebrate-badge" }, "✓ Joined"),
                h("h3", { style: "margin: 4px 0 6px; font-size: 18px" }, `${tracked.name} just joined ${homeName}!`),
                h("p", { style: "margin: 0" }, "Their phone is signed in and ready to open your Homestead's apps.")),
            );
            wizardState.joinedPeople.add(tracked.person);
            updatePreview();
          }
        }
      }

      if (!phoneCelebrated) {
        const newSession = (ev.recent_sessions || []).find(
          (s) => !baselineSessionIds.has(s.id) && (!s.invite || !claimedTrackedInviteIds.has(s.invite)),
        );
        if (newSession) {
          phoneCelebrated = true;
          renderAdminPhoneCard(newSession);
          if (newSession.principal) {
            wizardState.joinedPeople.add(newSession.principal);
            updatePreview();
          }
        }
      }
    } catch {
      // Transient poll or abort errors are safely ignored.
    } finally {
      if (onboardingPollController === controller) onboardingPollController = null;
    }
  };

  onboardingPollTimer = setInterval(pollOnboardingOnce, 2000);

  return h(
    "div",
    {},
    adminPhoneCard,
    h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Reach away from home (optional)"),
      tsActive
        ? h("p", {}, h("span", { class: "check-done" }, "✓ Tailscale is active: "), h("code", {}, state.homestead.tailscale_origin || ts.origin))
        : (tsReady
            ? h("div", { class: "row", style: "margin-top: 0" },
                h("button", {
                  type: "button",
                  class: "primary",
                  onclick: action(async () => {
                    accessOut.replaceChildren(h("p", { class: "muted" }, "Turning on Tailscale HTTPS…"));
                    await api("POST", "homestead/tailscale:enable", {});
                    state.homestead = await api("GET", "homestead");
                    welcomeView();
                  }),
                }, `Turn on Tailscale (${ts.origin})`))
            : null),
      h("details", { style: "margin-top: 10px" },
        h("summary", {}, "Have a friend's front door link (homestead-relay://…)?"),
        label("Front door link", relayUriIn),
        label("Your Homestead's name on that front door", relayNameIn),
        h("div", { class: "row" },
          h("button", {
            type: "button",
            onclick: action(async () => {
              const uri = relayUriIn.value.trim();
              if (!uri) throw new Error("Paste a homestead-relay:// link first.");
              await api("POST", "homestead/front-door:setUp", {
                provider: "shared",
                connect_uri: uri,
                name: relayNameIn.value.trim() || defaultSlug,
              });
              state.homestead = await api("GET", "homestead");
              accessOut.replaceChildren(h("div", { class: "banner", style: "margin-top: 10px" }, "✓ Front door connected! You can check its status under Front door anytime."));
            }),
          }, "Connect front door"))),
      h("p", { class: "muted", style: "margin-bottom: 0" }, "Want your own domain or Cloudflare Tunnel? You can set that up anytime under ", h("a", { href: "#/front-door", onclick: () => { stopOnboardingPoll(); } }, "Front door"), "."),
      accessOut),
    h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Add a family member"),
      h("p", { class: "muted" }, "Add someone now and scan the QR code on their phone — this page will celebrate the moment they join."),
      h("form", {
        onsubmit: async (ev) => {
          ev.preventDefault();
          const displayName = personNameIn.value.trim();
          if (!displayName) return;
          const pending = h("p", { class: "muted" }, `Creating invite for ${displayName}…`);
          inviteOut.prepend(pending);
          try {
            const created = await api("POST", `people?id=${encodeURIComponent(idFromName(displayName))}`, {
              display_name: displayName,
              role: personRoleIn.value,
            });
            peopleList.push(created);
            wizardState.members = [...peopleList];
            renderPeople();
            updatePreview();
            const inv = await api("POST", "invites", { person: `people/${created.id}` });
            personNameIn.value = "";
            const slot = h("div", {},
              h("p", { class: "check-done", style: "margin-bottom: 6px" }, `✓ ${created.display_name} added — scan this QR code on their phone or send a friendly text:`),
              inviteCard(inv, { recipientName: created.display_name }));
            pending.replaceWith(slot);
            baselineInviteClaims.set(inv.id, 0);
            trackedInvites.set(inv.id, {
              name: created.display_name,
              person: `people/${created.id}`,
              slot,
              celebrated: false,
            });
          } catch (e) {
            pending.replaceWith(errorBox(e));
          }
        },
      },
        label("Name", personNameIn),
        label("Role", personRoleIn),
        h("div", { class: "row" }, h("button", { type: "submit", class: "primary" }, "Add & show QR code"))),
      peopleWrap,
      inviteOut),
    h("div", { class: "wizard-footer no-print" },
      h("div", { class: "row", style: "margin-top: 0" },
        h("button", { type: "button", onclick: () => goToStep(2) }, "← Back"),
        h("button", { type: "button", class: "link", onclick: () => wizardFinish() }, "Skip to Home")),
      h("button", { type: "button", class: "primary", onclick: () => goToStep(4) }, "Next: Safety Net")),
  );
}

async function wizardStepSafetyNet(goToStep) {
  const person = (state.me?.principal || "").replace("people/", "");
  const backupSettings = await api("GET", "homestead/backup-settings").catch(() => ({
    enabled: true,
    folder: "",
    recovery_key_set: false,
    suggested_folders: [],
  }));
  if (!wizardState.recoveryKey && !backupSettings.recovery_key_set) {
    try {
      wizardState.recoveryKey = (await api("POST", "homestead:createRecoveryKey", {})).recovery_key;
    } catch {
      // Can be created later in Settings.
    }
  }
  const recovery = wizardState.recoveryKey;
  const suggested = Array.isArray(backupSettings.suggested_folders) ? backupSettings.suggested_folders : [];
  const statusOut = h("div");
  const verifyOut = h("div");
  const passkeyOut = h("div");
  const customIn = h("input", { value: backupSettings.folder || "", placeholder: "/path/to/backup/folder" });
  const savedCheck = h("input", { type: "checkbox", checked: wizardState.recoveryConfirmed });
  const finishBtn = h("button", {
    type: "button",
    class: "primary",
    disabled: Boolean(recovery && !wizardState.recoveryConfirmed),
    onclick: () => wizardFinish(),
  }, "Finish and go to Home");
  const recoveryHint = recovery
    ? h("p", {
        class: "muted",
        style: "margin: 6px 0 0; font-size: 13px",
        hidden: Boolean(wizardState.recoveryConfirmed),
      }, "Check the box above once you've saved or printed your recovery key to finish.")
    : null;
  if (recovery) {
    savedCheck.addEventListener("change", () => {
      wizardState.recoveryConfirmed = savedCheck.checked;
      finishBtn.disabled = !savedCheck.checked;
      if (recoveryHint) recoveryHint.hidden = savedCheck.checked;
    });
  }

  const chooseFolder = async (folderPath, labelName) => {
    statusOut.replaceChildren(h("p", { class: "muted" }, `Saving ${labelName} and running your first encrypted backup…`));
    const updated = await api("PATCH", "homestead/backup-settings", { folder: folderPath, enabled: true });
    customIn.value = updated.folder || folderPath;
    if (updated.recovery_key_set) {
      await api("POST", "homestead:backup", {});
      statusOut.replaceChildren(
        h("div", { class: "banner", style: "margin-top: 10px" },
          `✓ Backups are saving to ${labelName} (${updated.folder}) and your first encrypted backup is complete.`),
      );
    } else {
      statusOut.replaceChildren(
        h("div", { class: "banner", style: "margin-top: 10px" },
          `✓ Backup folder saved to ${labelName} (${updated.folder}).`),
      );
    }
  };

  const isLocalhostHost = location.hostname === "localhost" || location.hostname === "127.0.0.1" || location.hostname === "[::1]";
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const expectedOrigin = state.homestead?.tailscale_origin
    || (state.homestead?.remote_access === "relay" && state.homestead?.front_door?.origin)
    || null;
  const originMismatch = Boolean(expectedOrigin && location.origin !== expectedOrigin);

  return h(
    "div",
    {},
    h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Safety Net: Automatic off-site backups"),
      h("p", { class: "muted" }, "Your Homestead backs up every day, encrypted with your recovery key before leaving this computer. Saving copies into a cloud-synced folder protects your family's data even if this computer dies."),
      suggested.length
        ? h("div", { class: "cloud-grid" },
            ...suggested.map((sf) => h("div", { class: "cloud-card" },
              h("div", {},
                h("strong", {}, sf.name),
                h("p", { class: "muted", style: "margin: 4px 0 0; font-size: 13px; word-break: break-word" }, sf.path)),
              h("button", {
                type: "button",
                class: "primary",
                onclick: action(() => chooseFolder(sf.path, sf.name)),
              }, `Back up to ${sf.name}`))))
        : h("p", { class: "muted" }, "No synced cloud folder (iCloud Drive, Dropbox, Google Drive, or OneDrive) was found automatically on this computer."),
      h("div", { class: "row" },
        h("button", {
          type: "button",
          onclick: action(async () => {
            statusOut.replaceChildren(h("p", { class: "muted" }, "Enabling local backups…"));
            const updated = await api("PATCH", "homestead/backup-settings", { enabled: true });
            if (updated.recovery_key_set) {
              await api("POST", "homestead:backup", {});
              statusOut.replaceChildren(h("div", { class: "banner", style: "margin-top: 10px" }, `✓ Keeping encrypted backups on this computer (${updated.folder}). Your first backup is done.`));
            } else {
              statusOut.replaceChildren(h("div", { class: "banner", style: "margin-top: 10px" }, "✓ Keeping backups on this computer for now. You can pick a cloud folder anytime in Settings."));
            }
          }),
        }, "Keep backups on this computer for now"),
        h("button", {
          type: "button",
          onclick: action(async () => {
            verifyOut.replaceChildren(h("p", { class: "muted" }, "Testing latest backup…"));
            const r = await api("POST", "homestead:verifyBackup", recovery ? { recovery_key: recovery } : {});
            verifyOut.replaceChildren(
              h("div", { class: r.ok ? "banner" : "banner warn", style: "margin-top: 10px; display: block" },
                h("strong", {}, r.ok ? "Backup check passed" : "Backup check needs a backup first"),
                r.detail ? h("p", { style: "margin: 4px 0 0" }, r.detail) : null),
            );
          }),
        }, "Test latest backup")),
      h("details", { style: "margin-top: 12px" },
        h("summary", { class: "muted" }, "Or choose a custom folder"),
        label("Backup folder path", customIn, "Any existing folder, such as an external drive or synced folder."),
        h("div", { class: "row" },
          h("button", {
            type: "button",
            onclick: action(async () => {
              const p = customIn.value.trim();
              if (!p) throw new Error("Enter a full folder path first.");
              await chooseFolder(p, "custom folder");
            }),
          }, "Save custom folder"))),
      statusOut,
      verifyOut),
    recovery
      ? h("div", { class: "card" },
          h("h2", { style: "margin-top: 0" }, `${homesteadTitle(state.homestead, "Your Homestead")} — Emergency recovery key`),
          h("p", {}, "Write this down or print this page and keep it somewhere safe, like with your passports. It's shown only now. It gets you back in if you lose every device, and it's the only way to open your backups."),
          h("pre", { class: "key" }, recovery),
          h("div", { class: "row no-print" },
            h("button", { type: "button", onclick: (e) => copy(recovery, e.currentTarget) }, "Copy key"),
            h("button", { type: "button", onclick: () => window.print() }, "Print emergency sheet")),
          h("label", { class: "choice no-print" }, savedCheck, h("span", {}, "I've saved or printed my recovery key.")),
          recoveryHint)
      : h("div", { class: "card" },
          h("h2", { style: "margin-top: 0" }, "Emergency recovery key"),
          h("p", {}, backupSettings.recovery_key_set
            ? "Your emergency recovery key is already set. Keep the copy you saved somewhere safe."
            : "Create an emergency recovery key to turn on encrypted backups and protect your Homestead if you lose every device."),
          h("div", { class: "row no-print" },
            h("button", {
              type: "button",
              onclick: action(async () => {
                if (backupSettings.recovery_key_set && !confirm("Make a new recovery key? Backups made before this need the old key.")) return;
                const r = await api("POST", "homestead:createRecoveryKey", {});
                wizardState.recoveryKey = r.recovery_key;
                wizardState.recoveryConfirmed = false;
                welcomeView();
              }),
            }, backupSettings.recovery_key_set ? "Make a new recovery key" : "Create recovery key"))),
    h("div", { class: "card no-print" },
      h("h2", { style: "margin-top: 0" }, "Signing in on this device"),
      h("p", { class: "muted" }, originMismatch
        ? `Your Homestead's address is now ${expectedOrigin}. Open that address in your browser to save a passkey for it.`
        : (!passkeysOk
            ? "Passkeys need HTTPS (or localhost). Turn on Home Wi-Fi HTTPS or a front door to save a passkey on this device."
            : (isLocalhostHost
                ? "On this computer you're already signed in. If you plan to open a front door so phones can connect, wait and add your passkey at that address—otherwise you can add one here now."
                : "Add a passkey so you can sign in from this browser later, and from your phone."))),
      h("div", { class: "row" },
        originMismatch
          ? h("a", { class: "button", href: expectedOrigin, target: "_blank", rel: "noopener" }, `Open ${expectedOrigin}`)
          : h("button", {
              type: "button",
              disabled: !passkeysOk,
              onclick: action(async () => {
                await registerPasskey(person);
                passkeyOut.replaceChildren(h("p", { class: "check-done" }, "✓ Passkey saved on this device."));
              }),
            }, "Add a passkey now")),
      passkeyOut),
    h("div", { class: "wizard-footer no-print" },
      h("div", { class: "row", style: "margin-top: 0" },
        h("button", { type: "button", onclick: () => goToStep(3) }, "← Back"),
        h("button", {
          type: "button",
          class: "link",
          onclick: () => {
            if (recovery && !wizardState.recoveryConfirmed
              && !confirm("You haven't confirmed saving your emergency recovery key. It's only shown once — leave anyway?")) {
              return;
            }
            wizardFinish();
          },
        }, "Skip to Home")),
      finishBtn),
  );
}

function signInView() {
  $("#nav").hidden = true;
  const mobileBar = $("#mobile-bar");
  if (mobileBar) mobileBar.hidden = true;
  const saved = (() => { try { return localStorage.getItem("homestead.person") || ""; } catch { return ""; } })();
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const out = h("div");
  const oneTapCard = h(
    "div",
    { class: "card" },
    h("p", { style: "margin-top: 0" }, passkeysOk
      ? "Tap below to sign in with Face ID, Touch ID, or a passkey saved on this device."
      : "Passkeys need HTTPS. Turn on Home Wi-Fi HTTPS in Settings, or sign in right now with a 6-digit code above."),
    h("div", { class: "row" }, h("button", {
      class: passkeysOk ? "primary" : null,
      type: "button",
      disabled: !passkeysOk,
      onclick: async () => {
        out.replaceChildren();
        try {
          await passkeySignIn(null);
          location.reload();
        } catch (e) {
          out.append(errorBox(e));
        }
      },
    }, "Sign in with a passkey")),
    out,
  );

  // 6-digit Home Wi-Fi device pairing card (works over plain HTTP .local too!).
  let claimTimer = null;
  const pairOut = h("div");
  const stopClaim = () => {
    if (claimTimer) {
      clearInterval(claimTimer);
      claimTimer = null;
    }
  };
  const startPairing = async () => {
    stopClaim();
    pairOut.replaceChildren(h("p", { class: "muted" }, "Getting a 6-digit code…"));
    try {
      const started = await api("POST", "device-pairings", {});
      const statusEl = h("p", { class: "muted" }, "Waiting for approval on your Homestead computer…");
      pairOut.replaceChildren(
        h("div", { class: "pairing-code", "aria-live": "polite" }, started.code),
        statusEl,
        h("div", { class: "row" }, h("button", {
          type: "button",
          onclick: () => { stopClaim(); startPairing(); },
        }, "Get a new code")),
      );
      claimTimer = setInterval(async () => {
        try {
          const res = await api("POST", `device-pairings/${started.id}:claim`, {
            poll_secret: started.poll_secret,
            set_cookie: true,
          });
          if (res.state === "approved") {
            stopClaim();
            statusEl.textContent = "Approved! Signing you in…";
            location.reload();
          } else if (res.state === "denied") {
            stopClaim();
            pairOut.replaceChildren(h("p", { class: "error" }, "That sign-in request was declined. You can request a fresh code below."));
          } else if (typeof res.expires_in === "number") {
            const mins = Math.floor(res.expires_in / 60);
            const secs = String(res.expires_in % 60).padStart(2, "0");
            statusEl.textContent = `Enter this code on your Homestead computer and tap Approve (${mins}:${secs} left)…`;
          }
        } catch (e) {
          if (e.status === 404) {
            stopClaim();
            pairOut.replaceChildren(h("p", { class: "muted" }, "That code expired. Tap below to get a new 6-digit code."));
          }
        }
      }, 2000);
    } catch (e) {
      pairOut.replaceChildren(errorBox(e));
    }
  };
  const pairingCard = h(
    "div",
    { class: "card" },
    h("strong", {}, "Sign in with a 6-digit code (Home Wi-Fi)"),
    h("p", { class: "muted", style: "margin: 6px 0 12px" }, passkeysOk
      ? "On Home Wi-Fi without a passkey on this device yet? Get a 6-digit code and enter it on your Homestead computer to approve."
      : "On Home Wi-Fi, get a 6-digit code and enter it on your Homestead computer—no passkey or password needed."),
    h("div", { class: "row" }, h("button", {
      class: passkeysOk ? null : "primary",
      type: "button",
      onclick: startPairing,
    }, "Get a 6-digit code")),
    pairOut,
  );

  const who = h("input", { value: saved, placeholder: "alex", autocomplete: "username", required: true });
  const namedOut = h("div");
  const namedForm = h(
    "form",
    {
      class: "card",
      onsubmit: async (ev) => {
        ev.preventDefault();
        namedOut.replaceChildren();
        const person = idFromName(who.value);
        try {
          await passkeySignIn(person);
          try { localStorage.setItem("homestead.person", person); } catch { /* fine */ }
          location.reload();
        } catch (e) {
          namedOut.append(errorBox(e));
        }
      },
    },
    label("Your name in this Homestead", who),
    h("div", { class: "row" }, h("button", { type: "submit" }, "Sign in by name")),
    namedOut,
  );
  const next = safeSignInNext(location.hash);
  const hint = next
    ? h("p", { class: "muted" }, next.includes("/v1/shares/")
      ? "Sign in to open what was shared with you. If you don't have a passkey, ask your family for a fresh invite link."
      : "Sign in to continue to your app.")
    : null;
  show(
    h(
      "div",
      { class: "center" },
      h("h1", {}, `Sign in to ${homesteadTitle(state.homestead, "your Homestead")}`),
      hint,
      passkeysOk ? oneTapCard : pairingCard,
      passkeysOk ? pairingCard : oneTapCard,
      state.homestead.local_sign_in ? h("p", { class: "muted" }, "On the computer that runs your Homestead, open it from the Homestead app to sign in without a passkey.") : null,
      h("details", { style: "margin-bottom: 10px" },
        h("summary", {}, "Sign in by name instead"),
        namedForm),
      h("details", {},
        h("summary", {}, "Lost every device? Use your recovery key"),
        (() => {
          const keyIn = h("input", { autocomplete: "off", placeholder: "XXXX-XXXX-XXXX-…" });
          const res = h("div");
          return h("form", {
            class: "card",
            onsubmit: async (ev) => {
              ev.preventDefault();
              res.replaceChildren();
              try {
                await api("POST", "sessions:recover", { recovery_key: keyIn.value.trim(), set_cookie: true });
                location.reload();
              } catch (e) {
                res.append(errorBox(e));
              }
            },
          }, label("Recovery key", keyIn), h("div", { class: "row" }, h("button", { type: "submit" }, "Sign in")), res);
        })()),
    ),
  );
}

// ---------- home ----------

function qrNode(svgText) {
  if (!svgText) return null;
  const doc = new DOMParser().parseFromString(svgText, "image/svg+xml");
  const svg = doc.documentElement;
  if (!svg || svg.nodeName.toLowerCase() !== "svg") return null;
  return h("div", { class: "qr-box" }, document.importNode(svg, true));
}

function inviteCard(inv, { recipientName = "" } = {}) {
  const useLan = !inv.phones_can_reach && inv.lan_qr_svg && inv.lan_invite_link;
  const shownSvg = useLan ? inv.lan_qr_svg : inv.qr_svg;
  const shownLink = useLan ? inv.lan_invite_link : inv.invite_link;
  const homeLabel = homesteadTitle(state.homestead, "your Homestead");
  const greeting = recipientName ? `Hi ${recipientName}! ` : "";
  const friendlyText = `${greeting}You're invited to ${homeLabel} (our private family Homestead). Tap this invite link on your phone to open it — no password needed:\n${shownLink}`;
  return h(
    "div",
    { class: "card" },
    h("p", { style: "margin: 0 0 10px; font-weight: 600" }, `${homeLabel} — Invite`),
    h(
      "div",
      { class: "qr-wrap" },
      qrNode(shownSvg),
      h(
        "div",
        { style: "flex: 1 1 240px; min-width: 0" },
        h("p", { style: "margin-top: 0" }, "Point a phone camera at the code, or copy this link into a text or email. It works on up to ", inv.max_devices, " devices."),
        useLan
          ? h("p", { class: "muted" }, "Works on your home Wi-Fi right now. To let phones connect away from home too, ", h("a", { href: "#/front-door" }, "open a front door or Tailscale"), ".")
          : (!inv.phones_can_reach ? h("p", { class: "muted" }, "Phones outside this computer need home Wi-Fi or a front door before they can follow this link. ", h("a", { href: "#/front-door" }, "Open the front door")) : null),
        h("pre", {}, shownLink),
        h("div", { class: "row" },
          h("button", { type: "button", class: "primary", onclick: (e) => copy(friendlyText, e.currentTarget) }, "Copy friendly text message"),
          h("button", { type: "button", onclick: (e) => copy(shownLink, e.currentTarget) }, "Copy link")),
      ),
    ),
  );
}

function appLauncherGrid(apps, { manage = false } = {}) {
  const openable = (apps || []).filter((a) => a.has_pages && a.url);
  return h(
    "div",
    { class: "app-grid" },
    ...openable.map((a) => h(
      "div",
      { class: "app-card" },
      h(
        "div",
        { class: "app-card-top" },
        appIconBadge(a),
        h(
          "div",
          { style: "min-width: 0" },
          h("span", { class: "app-title" }, a.display_name),
          a.description ? h("p", { class: "muted" }, a.description) : null,
        ),
      ),
      h(
        "div",
        { class: "row", style: "margin-top: 0" },
        h("a", { class: "button primary", href: a.url, target: "_blank", rel: "noopener" }, "Open"),
        manage ? h("a", { class: "button", href: `#/apps/${a.id}` }, "Manage") : null,
      ),
    )),
  );
}

function sharesGrid(shares) {
  return h(
    "div",
    { class: "app-grid" },
    ...(shares || []).map((s) => h(
      "div",
      { class: "app-card" },
      h(
        "div",
        {},
        h("span", { class: "app-title" }, s.display_name || s.surface),
        h("p", { class: "muted" }, `From ${s.app_display_name || s.app.replace("apps/", "")}${s.update_time ? ` · Updated ${when(s.update_time)}` : ""}`),
      ),
      h(
        "div",
        { class: "row", style: "margin-top: 0" },
        h("a", { class: "button primary", href: `v1/${s.path}:open`, target: "_blank", rel: "noopener" }, "Open"),
      ),
    )),
  );
}

async function homeView() {
  const [stats, proposals, outbox, backupSettings, examples, appsRes, tasksRes, peopleRes, runsRes] = await Promise.all([
    api("GET", "homestead/stats").catch(() => null),
    api("GET", "proposals?state=open").catch(() => ({ results: [] })),
    api("GET", "notifications?state=pending").catch(() => ({ results: [] })),
    api("GET", "homestead/backup-settings").catch(() => null),
    api("GET", "examples").catch(() => ({ results: [] })),
    api("GET", "apps").catch(() => ({ results: [] })),
    api("GET", "agent-tasks?state=open").catch(() => ({ agent_tasks: [] })),
    api("GET", "people?max_page_size=20").catch(() => ({ results: [] })),
    api("GET", "agent-runs").catch(() => ({ agent_runs: [] })),
  ]);
  const safeStats = stats || { collections: {}, apps: (appsRes.results || []).length, files: 0 };
  const openTasks = Array.isArray(tasksRes?.agent_tasks) ? tasksRes.agent_tasks : (tasksRes?.results || []);
  const activeRuns = (Array.isArray(runsRes?.agent_runs) ? runsRes.agent_runs : (runsRes?.results || []))
    .filter((r) => r.state === "running" || r.state === "queued")
    .slice(0, 3);
  const people = (peopleRes && peopleRes.results) || [];
  const banners = [];
  const pwaTip = installPwaBanner(() => route());
  if (pwaTip) banners.push(pwaTip);
  if (proposals.results.length) {
    banners.push(h("div", { class: "banner" }, `${proposals.results.length} suggested ${proposals.results.length === 1 ? "change is" : "changes are"} waiting for you.`, h("a", { class: "button", href: "#/proposals" }, "Review")));
  }
  if (openTasks.length) {
    banners.push(h("div", { class: "banner" }, `${openTasks.length} ${openTasks.length === 1 ? "task is" : "tasks are"} waiting for your AI assistant.`, h("a", { class: "button", href: "#/proposals" }, "Open tasks")));
  }
  if (outbox.results.length) {
    banners.push(h("div", { class: "banner warn" }, `${outbox.results.length} ${outbox.results.length === 1 ? "message is" : "messages are"} ready to send.`, h("a", { class: "button", href: "#/outbox" }, "Send")));
  }
  const dismissed = (() => { try { return localStorage.getItem("homestead.checklist.dismissed") === "1"; } catch { return false; } })();
  const hasRemote = state.homestead.remote_access === "lan_https"
    || state.homestead.remote_access === "tailscale"
    || (state.homestead.remote_access === "relay" && state.homestead.front_door && state.homestead.front_door.origin);
  const hasBackupKey = backupSettings && backupSettings.recovery_key_set;
  const peopleCount = (safeStats.collections && safeStats.collections.people) || people.length || 0;
  const appsCount = safeStats.apps || 0;
  const hasFamily = peopleCount > 1;
  const hasApps = appsCount > 0;
  const allDone = hasRemote && hasBackupKey && hasFamily && hasApps;
  let checklist = null;
  if (!dismissed && !allDone) {
    const starterList = (examples.results || []).filter((e) => !e.installed);
    const checkRow = (done, titleText, detail, cta) => h(
      "div",
      { class: "check-row" },
      h("div", {}, h("span", { class: done ? "check-done" : "" }, done ? "✓ " : "○ "), h("strong", {}, titleText), h("div", { class: "muted" }, detail)),
      cta || null,
    );
    checklist = h(
      "div",
      { class: "card" },
      h("div", { class: "row", style: "justify-content: space-between; margin-top: 0" },
        h("h2", { style: "margin: 0" }, "Get started"),
        h("div", { class: "row", style: "margin-top: 0" },
          h("a", { class: "button", href: "#/welcome" }, "Open setup wizard"),
          h("button", { class: "link", onclick: () => { try { localStorage.setItem("homestead.checklist.dismissed", "1"); } catch {} route(); } }, "Hide"))),
      checkRow(hasBackupKey, "Encrypted backups", hasBackupKey ? `Saving to ${backupSettings.folder || "default folder"} (choose iCloud Drive or Dropbox in Settings for off-site copies).` : "Create a recovery key in Settings to turn on daily encrypted backups.", h("a", { class: "button", href: "#/settings?tab=backups" }, "Backup settings")),
      checkRow(hasRemote, "Reach from phones and anywhere", hasRemote ? `Open at ${(state.homestead.front_door && state.homestead.front_door.origin) || state.homestead.tailscale_origin || state.homestead.lan_https_origin || "Home Wi-Fi HTTPS"}.` : (state.homestead.lan_origin ? `On home Wi-Fi at ${state.homestead.lan_origin}. Turn on Home Wi-Fi HTTPS, Tailscale, or a front door for passkeys and away-from-home access.` : "Set up Home Wi-Fi HTTPS, Tailscale, or a front door so your family's phones and invited guests can connect."), h("a", { class: "button primary", href: "#/front-door" }, hasRemote ? "Manage" : "Set up remote access")),
      checkRow(hasFamily, "Add your family", hasFamily ? `${peopleCount} people added.` : "Add family members and scan a QR code on their phones to sign them in.", h("a", { class: "button", href: "#/people" }, "People")),
      checkRow(hasApps, "Install a starter app", hasApps ? `${appsCount} app${appsCount === 1 ? "" : "s"} installed.` : "Try a built-in app right away, or build your own with an AI assistant.", starterList.length ? h("div", { class: "row", style: "margin-top: 0" }, ...starterList.map((ex) => h("button", {
        onclick: action(async () => {
          await api("POST", "apps:installExample", { id: ex.id });
          await refreshTypes();
          toast(`${ex.display_name} installed!`, { tone: "ok" });
          route();
        }),
      }, `Install ${ex.display_name}`))) : h("a", { class: "button", href: "#/apps" }, "Apps")),
    );
  }
  const launchable = (appsRes.results || []).filter((a) => a.has_pages && a.url);
  const reachText = state.homestead.remote_access === "local" && state.homestead.lan_origin
    ? `Reachable on home Wi-Fi at ${state.homestead.lan_origin}.`
    : `Reachable ${({ local: "on this network only", lan_https: `on home Wi-Fi over HTTPS${state.homestead.lan_https_origin ? ` (${state.homestead.lan_https_origin})` : ""}`, tailscale: `on this network and through Tailscale${state.homestead.tailscale_origin ? ` (${state.homestead.tailscale_origin})` : ""}`, relay: "anywhere, through the front door" })[state.homestead.remote_access] || ""}.`;
  const whoName = (state.me && (state.me.display_name || (state.me.principal || "").replace("people/", ""))) || "";
  const familyStrip = people.length
    ? h(
      "div",
      { class: "family-strip", "aria-label": "Household members" },
      ...people.slice(0, 8).map((p) => h(
        "a",
        { class: "family-chip", href: `#/people/${p.id}` },
        h("span", { class: "avatar", "aria-hidden": "true" }, personInitials(p.display_name || p.id)),
        p.display_name || p.id,
      )),
      h("a", { class: "family-chip", href: "#/people" }, "+ Invite"),
    )
    : null;
  const activeRunsSection = activeRuns.length
    ? [
      h("h2", {}, "Your AI assistant is working"),
      h("div", { class: "card" }, ...activeRuns.map((run) => renderRunCard(run, {
        onFinished: () => {
          toast("Your AI assistant finished! Check Apps or Proposals.", { tone: "ok" });
          refreshTypes();
          refreshBadges();
        },
      }))),
    ]
    : null;
  const activityCard = state.recentActivity && state.recentActivity.length
    ? [
      h("h2", {}, "Recent activity"),
      h("div", { class: "card activity-list" }, ...state.recentActivity.slice(0, 5).map((ev) => h(
        "div",
        { class: "activity-row" },
        h("div", { class: "activity-main" },
          h("span", { "aria-hidden": "true" }, collectionIcon(ev.collection)),
          ev.kind === "removed"
            ? h("span", {}, `Removed item in ${words(ev.collection || "data")}`)
            : h("a", { href: ev.collection && ev.id ? `#/r/${ev.collection}/${ev.id}` : `#/c/${ev.collection}` }, `Updated ${words(ev.collection || "record")}`)),
        h("span", { class: "muted", style: "font-size: 13px" }, when(ev.time)),
      ))),
    ]
    : null;
  show(
    h("div", { class: "hero-greeting" },
      h("div", {},
        whoName ? h("p", { class: "hero-sub" }, `${timeOfDayGreeting()}, ${whoName}`) : null,
        h("h1", {}, homesteadTitle(state.homestead, "Your Homestead")),
        h("p", { class: "muted", style: "margin: 4px 0 0" }, reachText)),
      h("div", { class: "row", style: "margin-top: 0" },
        h("button", { type: "button", onclick: openCommandPalette }, "Quick jump ⌘K"),
        h("a", { class: "button primary", href: "#/apps" }, "Browse apps"))),
    familyStrip,
    ...banners,
    activeRunsSection,
    checklist,
    launchable.length
      ? [h("h2", {}, "Your apps"), appLauncherGrid(launchable, { manage: true })]
      : [h("h2", {}, "Your apps"), emptyState({ icon: "🧩", title: "No apps installed yet", detail: "Install a ready-made app from the catalog or wish for a custom one.", cta: h("a", { class: "button primary", href: "#/apps" }, "Explore apps") })],
    h("h2", {}, "Your data"),
    h("div", { class: "grid" }, ...state.types.map((t) => h(
      "a",
      { class: "tile", href: `#/c/${t.name}` },
      h("div", { class: "tile-head" },
        h("span", { class: "n" }, (safeStats.collections && safeStats.collections[t.name]) ?? 0),
        h("span", { class: "tile-icon", "aria-hidden": "true" }, collectionIcon(t.name))),
      title(t.name),
    ))),
    activityCard,
    h("h2", {}, "Also here"),
    h(
      "div",
      { class: "grid" },
      h("a", { class: "tile", href: "#/apps" }, h("div", { class: "tile-head" }, h("span", { class: "n" }, safeStats.apps), h("span", { class: "tile-icon", "aria-hidden": "true" }, "🧩")), "Apps"),
      h("a", { class: "tile", href: "#/settings?section=agents" }, h("div", { class: "tile-head" }, h("span", { class: "n" }, openTasks.length ? openTasks.length : "AI"), h("span", { class: "tile-icon", "aria-hidden": "true" }, "✨")), openTasks.length ? "AI assistant tasks" : "AI assistants"),
      h("div", { class: "tile" }, h("div", { class: "tile-head" }, h("span", { class: "n" }, safeStats.files), h("span", { class: "tile-icon", "aria-hidden": "true" }, "🗂️")), "Files"),
    ),
  );
}

// ---------- explorer ----------

function typeOf(name) {
  return state.types.find((t) => t.name === name);
}

function looksLikeCel(q) {
  return /[=<>!&|]|\b(?:in|has)\b|\.(?:contains|startsWith|endsWith)\(/.test(q);
}

function recordBlobId(record) {
  if (!record || typeof record !== "object") return null;
  for (const key of ["blob", "file", "image", "photo", "thumbnail"]) {
    const v = record[key];
    if (typeof v === "string" && v.startsWith("blobs/")) return v.slice("blobs/".length);
  }
  for (const v of Object.values(record)) {
    if (typeof v === "string" && v.startsWith("blobs/")) return v.slice("blobs/".length);
  }
  return null;
}

async function collectionView(name, pageToken) {
  let type = typeOf(name);
  if (!type) {
    await refreshTypes();
    type = typeOf(name);
  }
  if (!type) throw new Error(`There's no ${name} here.`);
  const savedQuery = sessionStorage.getItem(`filter.${name}`) || "";
  const searchIn = h("input", {
    type: "search",
    placeholder: `Search ${words(name)} or enter a CEL filter (e.g. merchant == "Costco")…`,
    value: savedQuery,
    style: "flex: 1 1 280px",
  });
  const table = h("div");
  const cols = type.fields.slice(0, 4).map((f) => f.name);
  const isMedia = name === "photos" || name === "documents";
  let viewMode = name === "photos" ? "gallery" : "table";
  let token = pageToken || null;
  let rows = [];

  async function load(reset) {
    if (reset) { token = null; rows = []; }
    const rawQ = searchIn.value.trim();
    const q = new URLSearchParams({ max_page_size: "50" });
    if (rawQ && looksLikeCel(rawQ)) q.set("filter", rawQ);
    if (token) q.set("page_token", token);
    sessionStorage.setItem(`filter.${name}`, rawQ);
    try {
      const page = await api("GET", `${name}?${q}`);
      rows = rows.concat(page.results);
      token = page.next_page_token || null;
      render();
    } catch (e) {
      table.replaceChildren(errorBox(e));
    }
  }

  function filteredRows() {
    const rawQ = searchIn.value.trim();
    if (!rawQ || looksLikeCel(rawQ)) return rows;
    const needle = rawQ.toLowerCase();
    return rows.filter((r) => {
      for (const f of type.fields) {
        const val = prettyValue(r[f.name]);
        if (val && val.toLowerCase().includes(needle)) return true;
      }
      return (r.id || "").toLowerCase().includes(needle);
    });
  }

  function render() {
    const visible = filteredRows();
    if (!visible.length) {
      const hasQuery = Boolean(searchIn.value.trim());
      table.replaceChildren(emptyState({
        icon: collectionIcon(name),
        title: hasQuery ? "Nothing matches your search" : `No ${words(name)} yet`,
        detail: hasQuery
          ? "Try a different keyword or clear the search box."
          : `Add your first ${words(type.type_name)} here, or let an app add them for you.`,
        cta: hasQuery
          ? h("button", { type: "button", onclick: () => { searchIn.value = ""; load(true); } }, "Clear search")
          : h("a", { class: "button primary", href: `#/r/${name}/new` }, `Add ${words(type.type_name)}`),
      }));
      return;
    }
    if (viewMode === "gallery") {
      table.replaceChildren(
        h(
          "div",
          { class: "photo-grid" },
          ...visible.map((r) => {
            const blobId = recordBlobId(r);
            const labelText = prettyValue(r[cols[0]]) || r.id;
            const isImg = name === "photos" || (typeof r.media_type === "string" && r.media_type.startsWith("image/"));
            return h(
              "a",
              { class: "photo-tile", href: `#/r/${name}/${r.id}` },
              blobId && isImg
                ? h("img", { class: "photo-thumb", src: `/v1/blobs/${encodeURIComponent(blobId)}:download`, alt: labelText, loading: "lazy" })
                : h("div", { class: "photo-placeholder", "aria-hidden": "true" }, collectionIcon(name)),
              h("div", { class: "photo-caption" }, labelText),
            );
          }),
        ),
        token ? h("div", { class: "row" }, h("button", { onclick: action(() => load(false)) }, "Show more")) : null,
      );
      return;
    }
    table.replaceChildren(
      h(
        "div",
        { class: "table" },
        h(
          "table",
          {},
          h("thead", {}, h("tr", {}, ...cols.map((c) => h("th", {}, title(c))), h("th", {}, "Owner"), h("th", {}, "Changed"))),
          h(
            "tbody",
            {},
            ...visible.map((r) =>
              h(
                "tr",
                {},
                ...cols.map((c, i) => h("td", {}, i === 0 ? h("a", { href: `#/r/${name}/${r.id}` }, prettyValue(r[c]) || r.id) : prettyValue(r[c]))),
                h("td", {}, r.owner === "household" ? "Household" : r.owner.replace("people/", "")),
                h("td", { class: "muted" }, when(r.update_time)),
              ),
            ),
          ),
        ),
      ),
      token ? h("div", { class: "row" }, h("button", { onclick: action(() => load(false)) }, "Show more")) : null,
    );
  }

  searchIn.addEventListener("input", () => {
    if (!looksLikeCel(searchIn.value.trim())) render();
  });

  const viewToggle = isMedia
    ? h("div", { class: "tabs", style: "margin: 0" },
      ...[["gallery", "Gallery"], ["table", "Table"]].map(([mode, lbl]) => h("button", {
        type: "button",
        class: `tab-btn${viewMode === mode ? " active" : ""}`,
        onclick: (ev) => {
          viewMode = mode;
          for (const b of ev.currentTarget.parentElement.querySelectorAll(".tab-btn")) {
            b.classList.toggle("active", b === ev.currentTarget);
          }
          render();
        },
      }, lbl)))
    : null;

  show(
    h("div", { class: "home-head" },
      h("h1", {}, `${collectionIcon(name)} ${title(name)}`),
      h("div", { class: "row", style: "margin-top: 0" },
        viewToggle,
        h("a", { class: "button primary", href: `#/r/${name}/new` }, `+ Add ${words(type.type_name)}`))),
    h(
      "form",
      { class: "row", style: "margin-bottom: 14px", onsubmit: (ev) => { ev.preventDefault(); load(true); } },
      searchIn,
      h("button", { type: "submit" }, "Search"),
    ),
    table,
  );
  await load(true);
}

function formatKind(spec) {
  if (!spec) return "string";
  if (typeof spec === "string") return spec;
  const kind = spec.kind || "string";
  if (kind === "enum" && Array.isArray(spec.values)) return `enum (${spec.values.join(" | ")})`;
  if (kind === "reference" && spec.collection) return `reference → ${spec.collection}`;
  if (kind === "array" && spec.of) return `list of ${formatKind(spec.of)}`;
  if (kind === "object" && Array.isArray(spec.fields)) {
    return `object { ${spec.fields.map((f) => `${f.name}: ${formatKind(f)}`).join(", ")} }`;
  }
  return kind;
}

function fieldHint(type) {
  return type.fields
    .map((f) => `${f.name}${f.required ? " (required)" : ""}: ${formatKind(f)}`)
    .join("\n");
}

function toDatetimeLocal(iso) {
  if (!iso || typeof iso !== "string") return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function buildSchemaForm(type, initialData) {
  const formEl = h("div", { class: "schema-form" });
  const getters = [];

  for (const f of type.fields) {
    const kind = typeof f.kind === "string" ? f.kind : (f.kind && f.kind.kind) || "string";
    const val = initialData[f.name];
    const reqMark = f.required ? " *" : "";

    if (kind === "bool") {
      const cb = h("input", { type: "checkbox", checked: Boolean(val) });
      formEl.append(h("label", { class: "bool-field" }, cb, h("span", {}, `${title(f.name)}${reqMark}`)));
      getters.push(() => [f.name, cb.checked]);
    } else if (kind === "enum" && Array.isArray(f.values)) {
      const sel = h("select", {},
        !f.required ? h("option", { value: "" }, "—") : null,
        ...f.values.map((opt) => h("option", { value: opt, selected: val === opt }, opt)));
      formEl.append(label(`${title(f.name)}${reqMark}`, sel));
      getters.push(() => [f.name, sel.value || undefined]);
    } else if (kind === "number") {
      const inp = h("input", { type: "number", step: "any", value: val !== undefined && val !== null ? String(val) : "" });
      formEl.append(label(`${title(f.name)}${reqMark}`, inp));
      getters.push(() => {
        const s = inp.value.trim();
        if (!s) return [f.name, undefined];
        const num = Number(s);
        if (Number.isNaN(num)) throw new Error(`${title(f.name)} must be a number.`);
        return [f.name, num];
      });
    } else if (kind === "money") {
      const amtIn = h("input", { type: "number", step: "0.01", placeholder: "0.00", value: val && val.amount !== undefined ? String(val.amount) : "" });
      const curIn = h("input", { type: "text", placeholder: "USD", maxlength: "3", value: (val && val.currency_code) || "USD" });
      formEl.append(h("label", {}, `${title(f.name)}${reqMark}`, h("div", { class: "money-inputs" }, amtIn, curIn)));
      getters.push(() => {
        const s = amtIn.value.trim();
        if (!s) return [f.name, undefined];
        const amount = Number(s);
        if (Number.isNaN(amount)) throw new Error(`${title(f.name)} amount must be a number.`);
        return [f.name, { amount, currency_code: (curIn.value.trim() || "USD").toUpperCase() }];
      });
    } else if (kind === "timestamp") {
      const dtIn = h("input", { type: "datetime-local", value: toDatetimeLocal(val) });
      formEl.append(label(`${title(f.name)}${reqMark}`, dtIn));
      getters.push(() => {
        const s = dtIn.value.trim();
        if (!s) return [f.name, undefined];
        const d = new Date(s);
        return [f.name, Number.isNaN(d.getTime()) ? s : d.toISOString()];
      });
    } else if (kind === "array" || kind === "object") {
      const ta = h("textarea", { rows: 3, spellcheck: "false", placeholder: kind === "array" ? '["item"]' : '{"key": "value"}' });
      if (val !== undefined && val !== null) ta.value = JSON.stringify(val, null, 2);
      const wrap = label(`${title(f.name)}${reqMark}`, ta, formatKind(f));
      wrap.classList.add("full-span");
      formEl.append(wrap);
      getters.push(() => {
        const s = ta.value.trim();
        if (!s) return [f.name, undefined];
        try {
          return [f.name, JSON.parse(s)];
        } catch (e) {
          throw new Error(`${title(f.name)} isn't valid JSON: ${e.message}`);
        }
      });
    } else {
      const inp = h("input", {
        type: "text",
        value: val !== undefined && val !== null ? String(val) : "",
        placeholder: kind === "reference" && f.collection ? `${f.collection}/id` : "",
      });
      formEl.append(label(`${title(f.name)}${reqMark}`, inp));
      getters.push(() => {
        const s = inp.value.trim();
        return [f.name, s === "" ? undefined : s];
      });
    }
  }

  return {
    el: formEl,
    read(base) {
      const next = {};
      if (base && base.owner !== undefined) next.owner = base.owner;
      if (base && base.ext !== undefined) next.ext = base.ext;
      for (const get of getters) {
        const [k, v] = get();
        if (v !== undefined) next[k] = v;
      }
      return next;
    },
  };
}

async function recordView(name, id) {
  let type = typeOf(name);
  if (!type) {
    await refreshTypes();
    type = typeOf(name);
  }
  if (!type) throw new Error(`There's no ${name} here.`);
  const isNew = id === "new";
  const record = isNew ? null : await api("GET", `${name}/${id}`);
  const editable = {};
  if (record) {
    for (const f of type.fields) if (record[f.name] !== undefined) editable[f.name] = record[f.name];
    editable.owner = record.owner;
    if (record.ext) editable.ext = record.ext;
  } else {
    for (const f of type.fields.filter((f) => f.required)) editable[f.name] = null;
  }

  let editorMode = "form";
  const schemaForm = buildSchemaForm(type, editable);
  const text = h("textarea", { rows: 14, spellcheck: "false" });
  text.value = JSON.stringify(editable, null, 2);
  const jsonWrap = h("div", { hidden: true },
    text,
    h("details", { style: "margin-top: 8px" }, h("summary", { class: "muted" }, "Fields this type has"), h("pre", {}, fieldHint(type))));
  const out = h("div");

  const modeTabs = h("div", { class: "tabs" },
    ...[["form", "Form"], ["json", "Raw JSON"]].map(([mode, lbl]) => h("button", {
      type: "button",
      class: `tab-btn${editorMode === mode ? " active" : ""}`,
      onclick: (ev) => {
        if (mode === "json" && editorMode === "form") {
          try {
            text.value = JSON.stringify(schemaForm.read(editable), null, 2);
          } catch {
            // Keep existing JSON if a form field is mid-edit.
          }
        }
        editorMode = mode;
        schemaForm.el.hidden = mode !== "form";
        jsonWrap.hidden = mode !== "json";
        for (const b of ev.currentTarget.parentElement.querySelectorAll(".tab-btn")) {
          b.classList.toggle("active", b === ev.currentTarget);
        }
      },
    }, lbl)));

  const save = action(async () => {
    out.replaceChildren();
    let body;
    if (editorMode === "form") {
      body = schemaForm.read(editable);
    } else {
      try {
        body = JSON.parse(text.value);
      } catch (e) {
        throw new Error(`That isn't valid JSON: ${e.message}`);
      }
    }
    if (isNew) {
      const made = await api("POST", name, body);
      toast(`Added ${words(type.type_name)}`, { tone: "ok" });
      location.hash = `#/r/${name}/${made.id}`;
      return;
    }
    // A merge patch: fields left out are cleared.
    for (const k of Object.keys(editable)) if (!(k in body)) body[k] = null;
    await api("PATCH", `${name}/${id}`, body, { "If-Match": record.__etag || record.etag });
    toast("Saved changes", { tone: "ok" });
    route();
  });

  const recordHeading = isNew ? `New ${words(type.type_name)}` : prettyValue(record[type.fields[0].name]) || record.id;
  const parts = [
    h("p", {}, h("a", { href: `#/c/${name}` }, `← ${title(name)}`)),
    h("h1", {}, recordHeading),
  ];

  const blobId = record ? recordBlobId(record) : null;
  if (blobId) {
    const dlUrl = `/v1/blobs/${encodeURIComponent(blobId)}:download`;
    const isImg = name === "photos" || (typeof record.media_type === "string" && record.media_type.startsWith("image/"));
    parts.push(
      h("div", { class: "card" },
        isImg ? h("img", { class: "media-preview", src: dlUrl, alt: recordHeading }) : null,
        h("div", { class: "row", style: "margin-top: 0" },
          h("a", { class: "button", href: dlUrl, target: "_blank", rel: "noopener" }, isImg ? "Open full image" : "Open attached file"))),
    );
  }

  if (record) {
    parts.push(
      h(
        "div",
        { class: "card" },
        h("table", {}, h("tbody", {}, ...type.fields.filter((f) => record[f.name] !== undefined).map((f) => h("tr", {}, h("th", {}, title(f.name)), h("td", {}, prettyNode(record[f.name])))),
          h("tr", {}, h("th", {}, "Path"), h("td", {}, h("code", {}, record.path))),
          record.delete_time ? h("tr", {}, h("th", {}, "Deleted"), h("td", {}, when(record.delete_time))) : null)),
      ),
    );
  }
  parts.push(
    h("div", { class: "card" },
      h("div", { class: "home-head", style: "margin-bottom: 6px" },
        h("h2", { style: "margin: 0" }, isNew ? "Details" : "Edit"),
        modeTabs),
      schemaForm.el,
      jsonWrap,
      h(
        "div",
        { class: "row" },
        h("button", { class: "primary", onclick: save }, isNew ? "Add" : "Save"),
        record && !record.delete_time
          ? h("button", {
            class: "danger",
            onclick: action(async () => {
              await api("DELETE", `${name}/${id}`);
              toast(`Deleted ${recordHeading}`, {
                actionLabel: "Undo",
                duration: 7000,
                onAction: async () => {
                  await api("POST", `${name}/${id}:undelete`, {});
                  toast(`Restored ${recordHeading}`, { tone: "ok" });
                  route();
                },
              });
              location.hash = `#/c/${name}`;
            }),
          }, "Delete")
          : null,
        record && record.delete_time
          ? h("button", {
            onclick: action(async () => {
              await api("POST", `${name}/${id}:undelete`, {});
              toast(`Restored ${recordHeading}`, { tone: "ok" });
              route();
            }),
          }, "Restore")
          : null,
      ),
      out),
  );
  if (record) {
    const revs = await api("GET", `${name}/${id}/revisions`);
    parts.push(
      h("h2", {}, "History"),
      h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...revs.results.map((r) => h("tr", {}, h("td", {}, title(r.op)), h("td", {}, r.actor), h("td", { class: "muted" }, when(r.create_time)), h("td", {}, h("details", {}, h("summary", {}, "Show"), h("pre", {}, JSON.stringify(r.snapshot, null, 2))))))))),
    );
  }
  show(...parts);
}

// ---------- people ----------

async function peopleView() {
  const people = (await api("GET", "people?max_page_size=200")).results;
  const nameIn = h("input", { placeholder: "June", required: true });
  const roleIn = h("select", {}, h("option", { value: "member" }, "Family member (lives here)"), h("option", { value: "guest" }, "Guest (sees only what's shared)"), h("option", { value: "admin" }, "Admin (runs the Homestead)"));
  const out = h("div");
  show(
    h("h1", {}, "People and sharing"),
    h(
      "div",
      { class: "table" },
      h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Name"), h("th", {}, "Role"), h("th", {}, "Email"))), h("tbody", {}, ...people.map((p) => h("tr", {}, h("td", {}, h("a", { href: `#/people/${p.id}` }, p.display_name)), h("td", {}, title(p.role)), h("td", {}, p.email || "")))))),
    h("h2", {}, "Add someone"),
    h(
      "form",
      {
        class: "card",
        onsubmit: async (ev) => {
          ev.preventDefault();
          out.replaceChildren();
          try {
            const p = await api("POST", `people?id=${idFromName(nameIn.value)}`, { display_name: nameIn.value.trim(), role: roleIn.value });
            state.justAddedPerson = p.id;
            location.hash = `#/people/${p.id}`;
          } catch (e) {
            out.append(errorBox(e));
          }
        },
      },
      label("Name", nameIn),
      label("They are a", roleIn),
      h("div", { class: "row" }, h("button", { class: "primary", type: "submit" }, "Add")),
      out,
    ),
  );
}

async function personView(id) {
  const p = await api("GET", `people/${id}`);
  const [devices, passkeys, shares] = await Promise.all([
    api("GET", `people/${id}/devices`),
    api("GET", `people/${id}/passkeys`),
    api("GET", `shares?person=people/${id}`).catch(() => ({ results: [] })),
  ]);
  const inviteOut = h("div");
  if (state.justAddedPerson === id) {
    state.justAddedPerson = null;
    try {
      const inv = await api("POST", "invites", { person: `people/${id}` });
      inviteOut.replaceChildren(inviteCard(inv));
    } catch {
      // They can still click Make an invite link below.
    }
  }
  const parts = [
    h("p", {}, h("a", { href: "#/people" }, "← People")),
    h("h1", {}, p.display_name),
    h("p", { class: "muted" }, `${title(p.role)}${p.email ? ` · ${p.email}` : ""}`),
    h("h2", {}, "Invite or add a device"),
    h("p", {}, `Scan the QR code on ${p.display_name}'s phone, or send them the link. Opening it signs them in on that device.`),
    h("div", { class: "row" }, h("button", {
      class: "primary",
      onclick: action(async () => {
        const inv = await api("POST", "invites", { person: `people/${id}` });
        inviteOut.replaceChildren(inviteCard(inv));
      }),
    }, "Make an invite link & QR code")),
    inviteOut,
    h("h2", {}, "Signed in on"),
    devices.results.length
      ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...devices.results.map((d) => h("tr", {}, h("td", {}, d.device_name || title(d.kind)), h("td", { class: "muted" }, d.last_used_time ? `Last used ${when(d.last_used_time)}` : ""), h("td", {}, h("button", { class: "danger", onclick: action(async () => { await api("DELETE", `people/${id}/devices/${d.id}`); route(); }) }, "Sign out")))))))
      : h("p", { class: "muted" }, "No devices yet."),
    h("h2", {}, "Passkeys"),
    passkeys.results.length
      ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...passkeys.results.map((k) => h("tr", {}, h("td", {}, k.display_name || "Passkey"), h("td", { class: "muted" }, when(k.create_time)), h("td", {}, h("button", { class: "danger", onclick: action(async () => { await api("DELETE", `people/${id}/passkeys/${k.id}`); route(); }) }, "Remove")))))))
      : h("p", { class: "muted" }, "None."),
    state.me.principal === `people/${id}` ? h("div", { class: "row" }, h("button", { onclick: action(async () => { await registerPasskey(id); route(); }) }, "Add a passkey on this device")) : null,
  ];
  if (shares.results.length) {
    parts.push(h("h2", {}, "Shared with them"), h("ul", {}, ...shares.results.map((s) => h("li", {}, `${s.display_name || s.surface} from ${s.app.replace("apps/", "")}`))));
  }
  parts.push(
    h("h2", {}, "Take away access"),
    h("p", {}, "Signs them out everywhere and cancels their invites and passkeys."),
    h("div", { class: "row" }, h("button", {
      class: "danger",
      onclick: action(async () => {
        if (!confirm(`Sign ${p.display_name} out everywhere?`)) return;
        await api("POST", `people/${id}:revokeAllAccess`, {});
        route();
      }),
    }, "Take away all access")),
  );
  show(...parts);
}

// ---------- apps ----------

function separateCollectionName(appKey, collName) {
  let ns = String(appKey || "app").toLowerCase().replace(/[^a-z0-9_]/g, "_");
  if (!/^[a-z]/.test(ns)) ns = `a${ns}`;
  const full = `${ns}_${collName}`;
  if (full.length <= 48) return full;
  if (collName.length + 2 <= 48) {
    let prefix = ns.slice(0, 47 - collName.length).replace(/_+$/, "");
    if (!prefix) prefix = "a";
    return `${prefix}_${collName}`;
  }
  let prefix = ns.slice(0, 8).replace(/_+$/, "") || "a";
  return `${prefix}_${collName.slice(0, 47 - prefix.length)}`;
}

function collectionApprovalSection(appKey, collections, overlapSuggestions, allowChoice) {
  const colls = Array.isArray(collections) ? collections : [];
  if (!colls.length) return { el: null, resolutions: () => ({}) };
  const sugByColl = new Map(
    (Array.isArray(overlapSuggestions) ? overlapSuggestions : []).map((s) => [s.app_collection, s]),
  );
  const picks = new Map();
  const items = colls.map((c) => {
    const fieldNames = (c.fields || []).map((f) => f.name).filter(Boolean);
    const desc = [
      c.description || "",
      fieldNames.length ? `Fields: ${fieldNames.join(", ")}` : "",
    ].filter(Boolean).join(" · ");
    const sug = sugByColl.get(c.name);
    let choiceEl = null;
    if (sug && allowChoice) {
      const groupName = `overlap-${appKey}-${c.name}`;
      const shareRadio = h("input", { type: "radio", name: groupName, value: "share", checked: true });
      const separateRadio = h("input", { type: "radio", name: groupName, value: "separate" });
      const meshOut = h("div");
      picks.set(c.name, { shareRadio, sug });
      choiceEl = h("div", { style: "margin: 8px 0 4px" },
        h("label", { class: "choice" },
          shareRadio,
          h("span", {},
            h("strong", {}, `Share with ${sug.target_collection}`),
            h("div", { class: "muted" }, sug.summary || `Combines with your Homestead's existing ${sug.target_collection} collection.`))),
        h("label", { class: "choice" },
          separateRadio,
          h("span", {},
            h("strong", {}, "Keep separate"),
            h("div", { class: "muted" }, "Creates its own separate collection in your Homestead."))),
        h("div", { class: "row", style: "margin-top: 6px" },
          h("button", {
            type: "button",
            onclick: action(async () => {
              const created = await api("POST", "agent-tasks", {
                kind: "mesh_schemas",
                title: `Connect ${appKey}'s ${c.name} with ${sug.target_collection}`,
                detail: sug.summary || `Map ${appKey}'s ${c.name} collection cleanly onto ${sug.target_collection} in your Homestead.`,
                context: {
                  app_id: appKey,
                  app_collection: c.name,
                  target_collection: sug.target_collection,
                  suggested_field_map: sug.field_map || {},
                },
              });
              meshOut.replaceChildren(
                h("div", { class: "banner", style: "margin-top: 8px" },
                  h("span", {}, "Queued for your AI assistant."),
                  h("button", {
                    type: "button",
                    onclick: (e) => copy(promptForAgentTask(created), e.currentTarget),
                  }, "Copy prompt for your AI assistant")),
              );
            }),
          }, "Ask my AI assistant to connect them")),
        meshOut);
    }
    return h("li", { style: "margin-bottom: 8px" },
      h("strong", {}, c.name),
      desc ? h("div", { class: "muted" }, desc) : null,
      choiceEl);
  });
  const el = h("div", { style: "margin: 12px 0" },
    h("p", {}, "Collections this app defines:"),
    h("ul", {}, ...items));
  const resolutions = () => {
    const out = {};
    for (const [collName, { shareRadio, sug }] of picks.entries()) {
      if (shareRadio.checked) {
        out[collName] = {
          mode: "bind_existing",
          target_collection: sug.target_collection,
          field_map: sug.field_map || {},
        };
      } else {
        out[collName] = {
          mode: "create_separate",
          target_name: separateCollectionName(appKey, collName),
        };
      }
    }
    return out;
  };
  return { el, resolutions };
}

function installedAppAdvisory(app, regById, allAdvisories) {
  const fromReg = regById.get(app.id)?.advisory;
  if (fromReg) return fromReg;
  const list = Array.isArray(allAdvisories) ? allAdvisories : [];
  return list.find((adv) => {
    if (adv.app_id !== app.id) return false;
    const patterns = [
      ...(Array.isArray(adv.versions) ? adv.versions : []),
      ...(adv.version ? [adv.version] : []),
    ];
    if (!patterns.length) return true;
    return patterns.some((p) => p === "*" || p === "all" || p === app.version);
  }) || null;
}

async function appsView() {
  const [appsRes, approvalsRes, registryRes] = await Promise.all([
    api("GET", "apps"),
    api("GET", "app-approvals").catch(() => ({ results: [] })),
    api("GET", "registry").catch(() => ({ apps: [], advisories: [], sources: [], offline: true })),
  ]);
  const apps = appsRes.results;
  const registryApps = Array.isArray(registryRes.apps) ? registryRes.apps : [];
  const registryAdvisories = Array.isArray(registryRes.advisories) ? registryRes.advisories : [];
  const regById = new Map(registryApps.map((r) => [r.id, r]));

  const picker = h("input", { type: "file", webkitdirectory: true, multiple: true });
  const folderOut = h("div");
  picker.addEventListener("change", async () => {
    folderOut.replaceChildren(h("p", { class: "muted" }, "Checking…"));
    try {
      const files = await readBundle(picker.files);
      const preview = await api("POST", "apps:previewInstall", { files });
      folderOut.replaceChildren(installCard(preview, { files }));
    } catch (e) {
      folderOut.replaceChildren(errorBox(e));
    }
  });

  const approvals = approvalsRes.results;
  const waiting = approvals.filter((a) => a.state === "pending");
  const connected = approvals.filter((a) => a.state === "approved");
  const connectedIds = new Set(connected.map((a) => a.app_key).concat(waiting.map((a) => a.app_key)));
  const installedApps = apps.filter((a) => !connectedIds.has(a.id));

  const registryPreviewOut = h("div");
  const openRegistryPreview = async (entryId) => {
    registryPreviewOut.replaceChildren(h("div", { class: "card" }, h("p", { class: "muted", style: "margin: 0" }, "Downloading and verifying bundle…")));
    registryPreviewOut.scrollIntoView({ behavior: "smooth", block: "nearest" });
    try {
      const preview = await api("POST", `registry/${encodeURIComponent(entryId)}:preview`, {});
      registryPreviewOut.replaceChildren(
        installCard(preview, {
          registryId: entryId,
          onCancel: () => registryPreviewOut.replaceChildren(),
        }),
      );
      registryPreviewOut.scrollIntoView({ behavior: "smooth", block: "nearest" });
    } catch (e) {
      registryPreviewOut.replaceChildren(errorBox(e));
    }
  };

  // Surface prominent advisory warning banners for any installed app matching a registry advisory.
  const activeAdvisories = installedApps
    .map((a) => ({ app: a, advisory: installedAppAdvisory(a, regById, registryAdvisories) }))
    .filter((x) => Boolean(x.advisory));

  // Browse apps interactive filter state.
  let queryText = "";
  let selectedCategory = "all";
  const categories = Array.from(
    new Set(registryApps.map((r) => String(r.category || "").trim().toLowerCase()).filter(Boolean)),
  ).sort();
  const catalogGrid = h("div");
  const filterPillsWrap = h("div", { class: "filter-pills" });

  const renderCategoryPills = () => {
    const allCats = ["all", ...categories];
    filterPillsWrap.replaceChildren(
      ...allCats.map((cat) => h("button", {
        type: "button",
        class: `filter-pill${selectedCategory === cat ? " active" : ""}`,
        onclick: () => {
          selectedCategory = cat;
          renderCategoryPills();
          renderCatalog();
        },
      }, cat === "all" ? "All" : title(cat))),
    );
  };

  const renderCatalog = () => {
    const q = queryText.trim().toLowerCase();
    const filtered = registryApps.filter((entry) => {
      if (selectedCategory !== "all" && String(entry.category || "").toLowerCase() !== selectedCategory) {
        return false;
      }
      if (!q) return true;
      const haystack = [
        entry.display_name,
        entry.id,
        entry.summary,
        entry.author,
        entry.category,
        ...(entry.tags || []),
        ...(entry.collections || []),
      ].filter(Boolean).join(" ").toLowerCase();
      return haystack.includes(q);
    });
    if (!filtered.length) {
      catalogGrid.replaceChildren(
        h("p", { class: "muted" }, registryApps.length ? "No apps match that filter." : "No apps in your configured registries yet."),
      );
      return;
    }
    catalogGrid.replaceChildren(
      h("div", { class: "app-grid" }, ...filtered.map((entry) => {
        const isNative = entry.kind === "native";
        const sourceRepo = entry.source?.github || entry.registry_source || "";
        const colls = Array.isArray(entry.collections) ? entry.collections : [];
        const links = entry.links || {};
        let actionsEl;
        if (isNative) {
          const linkBtns = [];
          if (links.ios) linkBtns.push(h("a", { class: "button primary", href: links.ios, target: "_blank", rel: "noopener noreferrer" }, "Get for iPhone"));
          if (links.android) linkBtns.push(h("a", { class: "button primary", href: links.android, target: "_blank", rel: "noopener noreferrer" }, "Get for Android"));
          if (links.homepage) linkBtns.push(h("a", { class: "button", href: links.homepage, target: "_blank", rel: "noopener noreferrer" }, "Get app"));
          actionsEl = h("div", {},
            h("div", { class: "row" }, ...linkBtns),
            h("p", { class: "muted", style: "font-size: 12px; margin-top: 8px" }, "Runs outside your Homestead and connects when you sign in from the app."));
        } else if (entry.update_available) {
          actionsEl = h("div", { class: "row" },
            h("button", {
              class: "primary",
              onclick: action(() => openRegistryPreview(entry.id)),
            }, `Preview update (${entry.version})`),
            h("a", { class: "button", href: `#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}` }, "Remix"),
            h("a", { class: "button", href: `#/apps/${encodeURIComponent(entry.id)}` }, "Manage"));
        } else if (entry.installed_version) {
          actionsEl = h("div", { class: "row" },
            h("span", { class: "pill open" }, `Installed (${entry.installed_version})`),
            h("a", { class: "button", href: `#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}` }, "Remix"),
            h("a", { class: "button", href: `#/apps/${encodeURIComponent(entry.id)}` }, "Manage"));
        } else {
          actionsEl = h("div", { class: "row" },
            h("button", {
              class: "primary",
              onclick: action(() => openRegistryPreview(entry.id)),
            }, "Preview & Install"),
            h("a", { class: "button", href: `#/studio?mode=remix&source=registry&app=${encodeURIComponent(entry.id)}` }, "Remix"));
        }
        return h("div", { class: "app-card" },
          h("div", {},
            h("div", { class: "app-card-head" },
              h("span", { class: "app-title" }, entry.display_name),
              h("span", { class: "pill" }, isNative ? "Phone app" : "Web app")),
            h("p", { class: "muted", style: "margin-top: 4px" }, entry.summary || ""),
            h("div", { class: "app-meta", style: "margin-top: 8px" },
              entry.author ? h("span", {}, `@${entry.author}`) : null,
              sourceRepo ? h("span", {}, h("code", {}, sourceRepo)) : null,
              entry.version ? h("span", {}, `v${entry.version}`) : null),
            colls.length
              ? h("p", { class: "muted", style: "font-size: 13px; margin-top: 8px" },
                  "Collections: ",
                  ...colls.flatMap((c, i) => (i > 0 ? [", ", h("code", {}, c)] : [h("code", {}, c)])))
              : null,
            entry.advisory
              ? h("div", { class: "banner warn", style: "margin-top: 10px; padding: 10px 12px; font-size: 13px" },
                  h("div", {},
                    h("strong", {}, `Notice (${entry.advisory.severity || "warning"}): `),
                    entry.advisory.summary || ""))
              : null),
          actionsEl);
      })),
    );
  };

  const searchInput = h("input", {
    type: "search",
    placeholder: "Search apps by name, collection, or tag…",
    oninput: (ev) => {
      queryText = ev.target.value;
      renderCatalog();
    },
  });
  renderCategoryPills();
  renderCatalog();

  show(
    h("div", { class: "row", style: "justify-content: space-between; align-items: center; margin-top: 0" },
      h("h1", { style: "margin: 0" }, "Apps"),
      h("a", { class: "button primary", href: "#/studio?mode=build" }, "Build an app with AI")),
    ...activeAdvisories.map(({ app, advisory }) =>
      h("div", { class: "banner warn", style: "margin-bottom: 12px" },
        h("div", {},
          h("strong", {}, `Registry notice for ${app.display_name}${app.version ? ` (${app.version})` : ""}`),
          h("p", { style: "margin: 4px 0 0" }, advisory.summary || "This app version has an active advisory."),
          h("p", { class: "muted", style: "margin: 4px 0 0; font-size: 13px" }, "Your family's records are untouched. You can inspect, undo recent changes, or uninstall this app.")),
        h("div", { class: "row", style: "margin-top: 0" },
          advisory.url && advisory.url.startsWith("https://")
            ? h("a", { class: "button", href: advisory.url, target: "_blank", rel: "noopener noreferrer" }, "Read notice")
            : null,
          h("a", { class: "button primary", href: `#/apps/${encodeURIComponent(app.id)}` }, "Review or uninstall")))),
    waiting.length ? h("div", {},
      h("h2", {}, "Waiting for you"),
      ...waiting.map((a) => {
        const schemaPicker = collectionApprovalSection(a.app_key, a.collections, a.overlap_suggestions, true);
        const originText = a.client_id.startsWith("http") ? `from ${a.client_id.split("/")[2]}` : "connected app";
        return h("div", { class: "card" },
          h("p", {}, h("strong", {}, a.display_name), ` · ${originText} · asked by ${a.requested_by.replace("people/", "")}`),
          h("p", { class: "banner" }, "This phone app runs outside your Homestead. Only share collections you're comfortable sending to it."),
          h("p", {}, "It wants to:"),
          h("ul", {}, ...a.permissions.map((p) => h("li", {}, p))),
          schemaPicker.el,
          a.approved_scopes.length ? h("p", { class: "muted" }, `Already allowed: ${a.approved_scopes.join(", ")}`) : null,
          h("p", { class: "muted" }, "Allowing it lets everyone in the family connect it. It acts for whoever connects it, never more than they could do."),
          h("div", { class: "row" },
            h("button", {
              class: "primary",
              onclick: action(async () => {
                const collection_resolutions = schemaPicker.resolutions();
                const payload = Object.keys(collection_resolutions).length ? { collection_resolutions } : {};
                await api("POST", `app-approvals/${a.app_key}:approve`, payload);
                await refreshTypes();
                route();
              }),
            }, "Allow for the family"),
            h("button", { onclick: action(async () => { await api("POST", `app-approvals/${a.app_key}:decline`, {}); route(); }) }, "Don't allow")));
      })) : null,
    connected.length ? h("div", {},
      h("h2", {}, "Phone and web apps"),
      h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...connected.map((a) => h("tr", {},
        h("td", {}, h("a", { href: `#/apps/${a.app_key}` }, a.display_name)),
        h("td", { class: "muted" }, a.client_id.startsWith("http") ? `from ${a.client_id.split("/")[2]}` : "Connected app"),
        h("td", { class: "muted" }, a.permissions.join("; ")),
        h("td", {}, h("button", { class: "danger", onclick: action(async () => {
          if (!confirm(`Remove ${a.display_name}? Everyone's connections to it stop.`)) return;
          await api("DELETE", `apps/${a.app_key}`);
          await refreshTypes();
          route();
        }) }, "Remove")))))))) : null,
    h("h2", {}, "Installed apps"),
    installedApps.length
      ? h("div", { class: "table" }, h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "App"), h("th", {}, "Version"), h("th", {}, "Installed"), h("th", {}))), h("tbody", {}, ...installedApps.map((a) => {
          const reg = regById.get(a.id);
          const isRemix = Boolean(a.remixed_from?.app_id);
          const adv = installedAppAdvisory(a, regById, registryAdvisories);
          return h("tr", {},
            h("td", {},
              h("a", { href: `#/apps/${a.id}` }, a.display_name),
              isRemix ? [" ", h("span", { class: "pill" }, `Remixed from ${a.remixed_from.app_id}`)] : null,
              adv ? [" ", h("span", { class: "pill failed" }, "Notice")] : null,
              a.description ? h("div", { class: "muted" }, a.description) : null),
            h("td", {},
              a.version || "Token only",
              !isRemix && reg?.update_available ? [" ", h("span", { class: "pill open" }, `Update available (${reg.version})`)] : null),
            h("td", { class: "muted" }, when(a.create_time)),
            h("td", {},
              h("div", { class: "row", style: "margin-top: 0" },
                !isRemix && reg?.update_available
                  ? h("button", {
                      onclick: action(() => openRegistryPreview(a.id)),
                    }, "Preview update")
                  : null,
                a.version
                  ? h("a", { class: "button", href: `#/studio?mode=change&app=${encodeURIComponent(a.id)}` }, "Customize")
                  : null,
                a.has_pages && a.url ? h("a", { class: "button primary", href: a.url, target: "_blank", rel: "noopener" }, "Open") : null)));
        }))))
      : h("p", { class: "muted" }, "No apps yet."),
    h("h2", {}, "Browse apps"),
    registryRes.offline
      ? h("p", { class: "banner", style: "margin-bottom: 12px" }, "Couldn't reach GitHub right now — showing built-in apps you can still install offline.")
      : null,
    registryPreviewOut,
    h("div", { class: "catalog-bar" }, searchInput, categories.length ? filterPillsWrap : null),
    catalogGrid,
    wishForAppCard({ source: "apps" }),
    h("h2", {}, "Ask your AI assistant"),
    await agentTasksSection(),
    h("h2", {}, "Install from a folder"),
    h("div", { class: "card" }, h("p", {}, "Choose the app's folder (the one with manifest.json). You'll see what it asks for before anything is installed."), picker, folderOut),
  );
}

async function readBundle(fileList) {
  const files = {};
  const list = Array.from(fileList);
  if (!list.length) throw new Error("Choose a folder.");
  const root = (list[0].webkitRelativePath || list[0].name).split("/")[0];
  for (const f of list) {
    let path = f.webkitRelativePath || f.name;
    if (path.startsWith(root + "/")) path = path.slice(root.length + 1);
    if (path.split("/").some((seg) => seg.startsWith("."))) continue;
    const bytes = new Uint8Array(await f.arrayBuffer());
    let bin = "";
    for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    files[path] = btoa(bin);
  }
  if (!files["manifest.json"]) throw new Error("That folder has no manifest.json.");
  return files;
}

function formatFieldMap(fieldMap) {
  const entries = Object.entries(fieldMap || {});
  if (!entries.length) return null;
  return entries.map(([from, to]) => `${from} → ${to}`).join(", ");
}

function bindingSummaryNode(appLabel, b) {
  const fieldMapText = formatFieldMap(b.field_map);
  const defaultsEntries = Object.entries(b.defaults || {});
  return h(
    "div",
    { class: "binding-info" },
    h(
      "div",
      {},
      h("strong", {}, `${appLabel}'s `),
      h("code", {}, b.app_collection),
      " → shared with ",
      h("a", { href: `#/c/${b.target_collection}` }, h("strong", {}, b.target_collection)),
      b.schema_version && b.schema_version > 1 ? [" ", h("span", { class: "pill" }, `v${b.schema_version}`)] : null,
    ),
    fieldMapText ? h("div", { class: "muted" }, `Fields mapped: ${fieldMapText}`) : null,
    b.filter ? h("div", { class: "muted" }, `Only items matching: `, h("code", {}, b.filter)) : null,
    defaultsEntries.length
      ? h("div", { class: "muted" }, `Defaults on new items: ${defaultsEntries.map(([k, v]) => `${k} = ${prettyValue(v)}`).join(", ")}`)
      : null,
  );
}

function aiDestinationText(aiSettings) {
  const mode = aiSettings?.mode || "off";
  if (mode === "local") {
    const kind = aiSettings?.local_provider?.kind;
    const label = kind === "lm_studio" ? "LM Studio" : kind === "ollama" ? "Ollama" : "your local AI server";
    return `Runs privately on this computer via ${label}.`;
  }
  if (mode === "cloud") {
    const kind = aiSettings?.cloud_provider?.kind;
    if (kind === "openai" && aiSettings?.cloud_provider?.auth_mode === "chatgpt_signin") {
      return "Uses your connected ChatGPT plan — never sent to the app developer.";
    }
    const label = { anthropic: "Claude (Anthropic)", openai: "OpenAI", gemini: "Gemini (Google)", openai_compat: "cloud AI" }[kind] || "cloud AI";
    return `Uses your configured ${label} provider — never sent to the app developer.`;
  }
  if (mode === "hybrid") {
    return "Uses your configured local and cloud AI providers — never sent to the app developer.";
  }
  return null;
}

function aiPrivacySection(aiMeta, hasAiScope, aiSettings) {
  if (!aiMeta && !hasAiScope) return null;
  const mode = aiSettings?.mode || "off";
  const dest = aiDestinationText(aiSettings);
  const needsAiWarning = Boolean(aiMeta?.required) && mode === "off";
  return h(
    "div",
    { style: "margin-top: 10px" },
    needsAiWarning
      ? h("div", { class: "banner warn", style: "display: block" },
          h("strong", {}, "AI model required"),
          h("p", { style: "margin: 4px 0 0" }, "This app needs an AI model set up on your Homestead to work. You can configure one in Settings."))
      : h("div", { class: "banner", style: "display: block" },
          h("strong", {}, "AI on your Homestead"),
          h("p", { style: "margin: 4px 0 0" },
            dest || "AI is turned off on your Homestead right now. Smart features stay off until you turn on a model in Settings.")),
    aiMeta?.reason
      ? h("p", { class: "muted", style: "margin: 6px 0 0" }, `Why it uses AI: ${aiMeta.reason}`)
      : null,
    aiMeta?.default_local_only
      ? h("p", { class: "muted", style: "margin: 4px 0 0" }, "Defaults to local AI on this computer only (never sent to cloud providers unless you change it).")
      : null,
  );
}

function installCard(preview, sourceOrFiles) {
  const opts = sourceOrFiles && (sourceOrFiles.registryId || sourceOrFiles.files)
    ? sourceOrFiles
    : { files: sourceOrFiles };
  const colls = Array.isArray(preview.collections) ? preview.collections : [];
  const overlaps = Array.isArray(preview.overlap_suggestions) ? preview.overlap_suggestions : [];
  const isUpgrade = Boolean(preview.current_version);
  const newScopes = Array.isArray(preview.new_scopes) ? preview.new_scopes : [];
  const addedCollections = Array.isArray(preview.added_collections) ? preview.added_collections : [];
  const reviewNotes = Array.isArray(preview.review) ? preview.review : [];
  const reviewWarnings = reviewNotes.filter((n) => n.level === "warning");
  const reviewInfos = reviewNotes.filter((n) => n.level !== "warning");
  const hasUpgradeExpansion = isUpgrade && (newScopes.length > 0 || addedCollections.length > 0);
  const regEntry = preview.registry_entry || null;
  const regSrc = regEntry?.source || null;
  const appId = String(regEntry?.id || preview.app || "app").replace(/^apps\//, "");
  const schemaPicker = overlaps.length
    ? collectionApprovalSection(appId, colls, overlaps, true)
    : null;
  const aiMeta = preview.ai || null;
  const hasAiScope = Boolean(aiMeta)
    || (Array.isArray(preview.permissions) && preview.permissions.some((p) => String(p).includes("AI")))
    || newScopes.some((s) => s === "ai:use" || s === "ai:vision");
  const aiBox = h("div");
  if (hasAiScope) {
    aiBox.replaceChildren(aiPrivacySection(aiMeta, true, { mode: "off" }));
    api("GET", "homestead/ai-settings")
      .then((aiSettings) => {
        aiBox.replaceChildren(aiPrivacySection(aiMeta, true, aiSettings));
      })
      .catch(() => {});
  }
  return h(
    "div",
    { class: "card" },
    h("h2", { style: "margin-top: 0" }, isUpgrade ? `Upgrade ${preview.display_name} from ${preview.current_version} to ${preview.version}` : `Install ${preview.display_name} ${preview.version}`),
    regEntry
      ? h("p", { class: "muted", style: "margin-top: 0; font-size: 13px" },
          regSrc?.github ? ["Source: ", h("code", {}, `github.com/${regSrc.github}`)] : null,
          regSrc?.commit ? [" @ ", h("code", { title: regSrc.commit }, regSrc.commit.slice(0, 12))] : null,
          regSrc?.path && regSrc.path !== "." ? [" (", h("code", {}, regSrc.path), ")"] : null,
          regEntry.bundle_sha256 ? [" · SHA-256 ", h("code", { title: regEntry.bundle_sha256 }, `${regEntry.bundle_sha256.slice(0, 16)}…`)] : null)
      : null,
    h("p", { class: "banner" }, "Runs privately inside your Homestead. Its server code has no internet access, and its pages are restricted to your Homestead."),
    aiBox,
    hasUpgradeExpansion
      ? h("div", { class: "banner warn", style: "margin-top: 10px" },
          h("div", {},
            h("strong", {}, "This update asks for more access"),
            newScopes.length ? h("p", { style: "margin: 6px 0 0" }, `New permissions: ${newScopes.join(", ")}`) : null,
            addedCollections.length ? h("p", { style: "margin: 4px 0 0" }, `Additional collections: ${addedCollections.join(", ")}`) : null))
      : null,
    h("p", {}, "It will be able to:"),
    h("ul", {}, ...preview.permissions.map((p) => h("li", {}, p))),
    schemaPicker
      ? schemaPicker.el
      : (colls.length
          ? h("div", {},
              h("p", {}, "Collections it defines:"),
              h("ul", {}, ...colls.map((c) => h("li", {},
                h("code", {}, c.name),
                c.description ? ` — ${c.description}` : "",
                c.status === "conflict" || c.overlaps ? [" ", h("span", { class: "pill failed" }, "Overlaps existing")] : null))))
          : null),
    reviewWarnings.length
      ? h("div", { class: "banner warn", style: "margin-top: 10px" },
          h("div", {},
            h("strong", {}, "The steward's warnings"),
            h("ul", {}, ...reviewWarnings.map((n) => h("li", {}, n.message)))))
      : null,
    reviewInfos.length
      ? h("div", { class: "banner", style: "margin-top: 10px" },
          h("div", {},
            h("strong", {}, "Review notes"),
            h("ul", {}, ...reviewInfos.map((n) => h("li", {}, n.message)))))
      : null,
    h("div", { class: "row" },
      h("button", {
        class: "primary",
        onclick: action(async () => {
          const collection_resolutions = schemaPicker ? schemaPicker.resolutions() : {};
          const hasRes = Object.keys(collection_resolutions).length > 0;
          let app;
          if (opts.registryId) {
            app = await api(
              "POST",
              `registry/${encodeURIComponent(opts.registryId)}:install`,
              hasRes ? { collection_resolutions } : {},
            );
          } else {
            const payload = hasRes ? { files: opts.files, collection_resolutions } : { files: opts.files };
            app = await api("POST", "apps:install", payload);
          }
          await refreshTypes();
          location.hash = `#/apps/${app.id}`;
        }),
      }, isUpgrade ? "Upgrade" : "Install"),
      opts.onCancel ? h("button", { onclick: opts.onCancel }, "Cancel") : null),
  );
}

async function appView(id) {
  const isAdmin = state.me?.role === "admin";
  const [app, versions, runs, bindingsRes] = await Promise.all([
    api("GET", `apps/${id}`),
    api("GET", `apps/${id}/versions`).catch(() => ({ results: [] })),
    api("GET", `apps/${id}/runs`).catch(() => ({ results: [] })),
    api("GET", `bindings?app=${encodeURIComponent(id)}`).catch(() => ({ results: [] })),
  ]);
  const declared = Array.isArray(app.collections) ? app.collections : [];
  const bindings = Array.isArray(bindingsRes.results) ? bindingsRes.results : [];
  const usesAi = Array.isArray(app.scopes) && app.scopes.some((s) => s === "ai:use" || s === "ai:vision");
  const [aiPolicy, aiSettings] = isAdmin && usesAi
    ? await Promise.all([
        api("GET", `apps/${encodeURIComponent(id)}/ai-policy`).catch(() => null),
        api("GET", "homestead/ai-settings").catch(() => ({ mode: "off", default_daily_calls_local: 100, default_daily_calls_cloud: 50 })),
      ])
    : [null, null];
  const aiPolicyStatus = h("span", { class: "muted", style: "margin-left: 8px" });
  const aiPolicyCard = (() => {
    if (!isAdmin || !usesAi || !aiPolicy) return null;
    const localOnlyCb = h("input", {
      type: "checkbox",
      checked: Boolean(aiPolicy.local_only),
      onchange: action(async () => {
        aiPolicyStatus.textContent = "Saving…";
        const updated = await api("PATCH", `apps/${encodeURIComponent(id)}/ai-policy`, {
          local_only: localOnlyCb.checked,
        });
        aiPolicy.local_only = updated.local_only;
        aiPolicyStatus.textContent = updated.local_only
          ? "Locked to local AI on this computer."
          : "Allowed to use your Homestead's configured AI provider.";
      }),
    });
    const usedCalls = aiPolicy.usage_today?.call_count ?? 0;
    const defaultLimit = (aiPolicy.local_only || aiSettings?.mode === "local")
      ? (aiSettings?.default_daily_calls_local ?? 100)
      : (aiSettings?.default_daily_calls_cloud ?? 50);
    const effectiveLimit = aiPolicy.daily_call_limit ?? defaultLimit;
    const totalTokens = (aiPolicy.usage_today?.input_tokens ?? 0) + (aiPolicy.usage_today?.output_tokens ?? 0);
    return [
      h("h2", {}, "AI privacy & usage"),
      h("div", { class: "card" },
        h("label", { class: "choice" },
          localOnlyCb,
          h("span", {},
            h("strong", {}, "Keep AI on this computer only (local-only)"),
            h("br"),
            h("span", { class: "muted" }, "Blocks this app from ever using cloud AI models. If no local model is set up, its AI requests will be refused instead of falling back to the cloud."))),
        h("p", { class: "muted", style: "margin: 10px 0 0" },
          `Today's usage: ${usedCalls} / ${effectiveLimit} calls`,
          totalTokens > 0 ? ` (${totalTokens.toLocaleString()} tokens)` : "",
          aiPolicyStatus)),
    ];
  })();
  const undoOut = h("div");
  const countLabel = (n, verb) => `${verb} ${n} ${n === 1 ? "record" : "records"}`;
  const undoSummary = (res) => {
    const parts = [];
    if (res.restored) parts.push(countLabel(res.restored, "restore"));
    if (res.deleted) parts.push(countLabel(res.deleted, "remove"));
    return parts.join(" and ");
  };
  const startUndo = action(async () => {
    undoOut.replaceChildren(h("p", { class: "muted" }, "Checking changes from this app…"));
    const preview = await api("POST", `apps/${encodeURIComponent(id)}:undoChanges`, { dry_run: true });
    const total = (preview.restored || 0) + (preview.deleted || 0);
    if (!total) {
      undoOut.replaceChildren(h("p", { class: "muted" }, "No changes from this app to undo."));
      return;
    }
    const records = Array.isArray(preview.records) ? preview.records : [];
    const shown = records.slice(0, 15);
    const extra = records.length - shown.length;
    undoOut.replaceChildren(
      h("div", { class: "banner warn", style: "margin-top: 10px; display: block" },
        h("strong", {}, `Ready to ${undoSummary(preview)}`),
        h("p", { style: "margin: 6px 0" },
          `This will ${undoSummary(preview)} touched by ${app.display_name}. Every undo step is saved in your Homestead's history.`),
        shown.length
          ? h("ul", { style: "margin: 6px 0" },
              ...shown.map((rec) => h("li", {}, h("code", {}, rec))),
              extra > 0 ? h("li", { class: "muted" }, `…and ${extra} more`) : null)
          : null,
        h("div", { class: "row" },
          h("button", {
            class: "danger",
            onclick: action(async () => {
              undoOut.replaceChildren(h("p", { class: "muted" }, "Undoing changes…"));
              const result = await api("POST", `apps/${encodeURIComponent(id)}:undoChanges`, { dry_run: false });
              await refreshTypes();
              const doneParts = [];
              if (result.restored) doneParts.push(`restored ${result.restored} ${result.restored === 1 ? "record" : "records"}`);
              if (result.deleted) doneParts.push(`removed ${result.deleted} ${result.deleted === 1 ? "record" : "records"}`);
              undoOut.replaceChildren(
                h("p", { class: "banner", style: "margin-top: 10px" },
                  doneParts.length
                    ? `Done — ${doneParts.join(" and ")}.`
                    : "No changes from this app to undo."));
            }),
          }, "Confirm undo"),
          h("button", {
            onclick: () => undoOut.replaceChildren(),
          }, "Cancel"))),
    );
  });
  show(
    h("p", {}, h("a", { href: "#/apps" }, "← Apps")),
    h("h1", {}, app.display_name),
    h("p", { class: "muted" },
      app.version ? `Version ${app.version}` : "Connected app",
      app.remixed_from?.app_id ? [" · ", h("span", { class: "pill" }, `Remixed from ${app.remixed_from.app_id}${app.remixed_from.version ? ` (${app.remixed_from.version})` : ""}`)] : null),
    app.description ? h("p", {}, app.description) : null,
    h("div", { class: "row" },
      app.has_pages && app.url ? h("a", { class: "button primary", href: app.url, target: "_blank", rel: "noopener" }, "Open") : null,
      app.version ? h("a", { class: "button", href: `#/studio?mode=change&app=${encodeURIComponent(id)}` }, "Customize with AI") : null,
      app.version ? h("a", { class: "button", href: `#/studio?mode=remix&source=installed&app=${encodeURIComponent(id)}` }, "Remix") : null),
    h("h2", {}, "It can"),
    h("ul", {}, ...app.scopes.map((s) => h("li", {}, h("code", {}, s)))),
    aiPolicyCard,
    h("h2", {}, "Data & connections"),
    h(
      "div",
      { class: "card" },
      h("p", { style: "margin-top: 0" },
        h("strong", {}, "Collections this app defines"),
        app.schema_version ? [" ", h("span", { class: "pill" }, `Schema v${app.schema_version}`)] : null),
      declared.length
        ? h("ul", {}, ...declared.map((c) => {
            const fieldSummary = (c.fields || []).map((f) => `${f.name} (${formatKind(f)})`).join(", ");
            return h("li", { style: "margin-bottom: 8px" },
              h("strong", {}, c.name),
              c.description ? ` — ${c.description}` : "",
              fieldSummary ? h("div", { class: "muted" }, `Fields: ${fieldSummary}`) : null);
          }))
        : h("p", { class: "muted" }, "This app uses existing collections and doesn't define its own."),
      h("p", {}, h("strong", {}, "Connected collections")),
      bindings.length
        ? h("div", {}, ...bindings.map((b) => h(
            "div",
            { class: "binding-row" },
            bindingSummaryNode(app.display_name, b),
            h("button", {
              class: "danger",
              onclick: action(async () => {
                if (!confirm(`Unlink ${app.display_name}'s "${b.app_collection}" from "${b.target_collection}"? Your household records stay safe, and the app will stop reading or writing through this link.`)) return;
                await api("DELETE", `bindings/${encodeURIComponent(b.id)}`);
                await refreshTypes();
                route();
              }),
            }, "Unlink"),
          )))
        : h("p", { class: "muted", style: "margin-bottom: 0" }, "No collection connections right now."),
    ),
    versions.results.length > 1
      ? [h("h2", {}, "Versions"), h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...versions.results.map((v) => h("tr", {}, h("td", {}, v.version), h("td", { class: "muted" }, when(v.install_time || v.create_time)), h("td", {}, v.version === app.version ? "Installed" : h("button", { onclick: action(async () => { await api("POST", `apps/${id}:rollback`, { version: v.version }); await refreshTypes(); route(); }) }, "Switch to this")))))))]
      : null,
    h("h2", {}, "Recent runs"),
    runs.results.length
      ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...runs.results.slice(0, 20).map((r) => {
          const fixPrompt = r.status === "failed"
            ? `Fix the failing "${r.handler}" handler in ${id}.\nError: ${r.error || "unknown error"}${Array.isArray(r.logs) && r.logs.length ? `\nLogs:\n${r.logs.slice(0, 10).join("\n")}` : ""}`
            : null;
          return h("tr", {},
            h("td", {}, r.handler),
            h("td", {}, h("span", { class: `pill ${r.status === "failed" ? "failed" : ""}` }, r.status)),
            h("td", { class: "muted" }, `${words(r.event_type)} · ${when(r.start_time)}`),
            h("td", {},
              h("div", { class: "row", style: "margin-top: 0; align-items: center" },
                fixPrompt
                  ? h("a", {
                      class: "button",
                      href: `#/studio?mode=change&app=${encodeURIComponent(id)}&prompt=${encodeURIComponent(fixPrompt)}`,
                    }, "Fix with AI")
                  : null,
                h("details", {}, h("summary", {}, "Details"), h("pre", {}, [r.error, ...(r.logs || []), r.result !== undefined ? JSON.stringify(r.result, null, 2) : ""].filter(Boolean).join("\n"))))));
        }))))
      : h("p", { class: "muted" }, "No runs yet."),
    isAdmin
      ? [
          h("h2", {}, "Undo changes"),
          h("div", { class: "card" },
            h("p", { style: "margin-top: 0" }, `Revert records created, edited, or deleted by ${app.display_name}. You'll see what will change before anything is undone.`),
            h("div", { class: "row" },
              h("button", { onclick: startUndo }, "Undo recent changes")),
            undoOut),
        ]
      : null,
    h("h2", {}, "Remove"),
    h(
      "div",
      { class: "row" },
      h("button", { onclick: action(async () => { const data = await api("GET", `apps/${id}:exportData`); download(`${id}-data.json`, JSON.stringify(data, null, 2)); }) }, "Download its data"),
      h("button", { class: "danger", onclick: action(async () => { if (!confirm(`Uninstall ${app.display_name}? Its notes on your records stay.`)) return; await api("POST", `apps/${id}:uninstall`, { data: "keep" }); await refreshTypes(); location.hash = "#/apps"; }) }, "Uninstall"),
      h("button", { class: "danger", onclick: action(async () => { if (!confirm(`Uninstall ${app.display_name} and remove everything it added?`)) return; await api("POST", `apps/${id}:uninstall`, { data: "delete" }); await refreshTypes(); location.hash = "#/apps"; }) }, "Uninstall and remove its data"),
    ),
  );
}

function download(name, text) {
  const a = h("a", { href: URL.createObjectURL(new Blob([text], { type: "application/json" })), download: name });
  document.body.append(a);
  a.click();
  a.remove();
}

// ---------- proposals ----------

async function proposalsView() {
  const all = (await api("GET", "proposals")).results;
  const open = all.filter((p) => p.state === "open");
  const rest = all.filter((p) => p.state !== "open");
  const list = (items) => h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...items.map((p) => h("tr", {}, h("td", {}, h("a", { href: `#/proposals/${p.id}` }, p.title)), h("td", {}, h("span", { class: `pill ${p.state}` }, p.state)), h("td", { class: "muted" }, `${p.proposer} · ${when(p.create_time)}`))))));
  show(
    h("h1", {}, "Proposals"),
    h("p", { class: "muted" }, "AI assistants and family members suggest changes here. Nothing happens until you approve."),
    open.length ? list(open) : h("p", {}, "Nothing waiting."),
    h("h2", {}, "Agent tasks"),
    await agentTasksSection(),
    rest.length ? [h("h2", {}, "Earlier"), list(rest)] : null,
  );
}

function renderSchemaMigrationPreview(preview) {
  const changes = Array.isArray(preview.changes) ? preview.changes : [];
  const bindings = Array.isArray(preview.bindings) ? preview.bindings : [];
  const colls = Array.isArray(preview.collections) ? preview.collections : [];
  const tier = String(preview.tier || "").toLowerCase();
  const tierLabel = tier === "breaking"
    ? "Breaking change — needs your approval"
    : tier === "additive"
      ? "Additive update"
      : "Schema update";
  const fromVer = preview.from_version ? `v${preview.from_version} → ` : "";
  const toVer = preview.schema_version ? `v${preview.schema_version}` : "";
  return h(
    "div",
    { class: "card" },
    h("p", { style: "margin-top: 0" },
      h("strong", {}, preview.app_id || "App"),
      " wants to update its data layout ",
      toVer ? h("code", {}, `${fromVer}${toVer}`) : null,
      " ",
      h("span", { class: `pill ${tier === "breaking" ? "failed" : "open"}` }, tierLabel)),
    changes.length
      ? h("ul", {}, ...changes.map((c) => {
          const cTier = String(c.tier || "").toLowerCase();
          return h("li", { style: "margin-bottom: 6px" },
            h("span", { class: `pill ${cTier === "breaking" ? "failed" : "open"}` }, cTier === "breaking" ? "Breaking" : "Additive"),
            " ",
            c.summary || `${c.collection}${c.field ? `.${c.field}` : ""}: ${words(String(c.kind || "changed"))}`);
        }))
      : h("p", { class: "muted" }, "No field-level changes listed."),
    bindings.length
      ? [
          h("p", {}, h("strong", {}, "How it will connect to your Homestead's data:")),
          ...bindings.map((b) => h("div", { class: "binding-row" }, bindingSummaryNode(preview.app_id || "App", b))),
        ]
      : null,
    colls.length
      ? h("details", { style: "margin-top: 10px" },
          h("summary", { class: "muted" }, `Inspect ${colls.length} updated ${colls.length === 1 ? "collection" : "collections"}`),
          h("ul", {}, ...colls.map((c) => h("li", {},
            h("strong", {}, c.name),
            " — ",
            (c.fields || []).map((f) => `${f.name} (${formatKind(f)})`).join(", ")))))
      : null,
  );
}

function renderUpsertBindingPreview(preview) {
  const b = preview.binding || {};
  const fieldEntries = Object.entries(b.field_map || {});
  const defaultsEntries = Object.entries(b.defaults || {});
  const samples = Array.isArray(preview.sample_projections) ? preview.sample_projections : [];
  return h(
    "div",
    { class: "card" },
    h("p", { style: "margin-top: 0" },
      h("strong", {}, `${b.app_id || "This app"}'s `),
      h("code", {}, b.app_collection || ""),
      " will share data with ",
      h("a", { href: `#/c/${b.target_collection || ""}` }, h("strong", {}, b.target_collection || "")),
      b.schema_version ? [" ", h("span", { class: "pill" }, `v${b.schema_version}`)] : null),
    preview.replaces_binding
      ? h("p", { class: "muted" }, `This replaces its existing connection to "${preview.replaces_binding.target_collection}".`)
      : null,
    h("p", {}, h("strong", {}, "Field mapping")),
    fieldEntries.length
      ? h("div", { class: "table" },
          h("table", {},
            h("thead", {}, h("tr", {}, h("th", {}, "App field"), h("th", {}, "Household field"))),
            h("tbody", {}, ...fieldEntries.map(([from, to]) => h("tr", {}, h("td", {}, h("code", {}, from)), h("td", {}, h("code", {}, to)))))))
      : h("p", { class: "muted" }, "Fields match directly without renaming."),
    b.filter
      ? h("p", {}, h("strong", {}, "Filter: "), "Only includes items matching ", h("code", {}, b.filter))
      : null,
    defaultsEntries.length
      ? h("p", {}, h("strong", {}, "Defaults on new items: "), defaultsEntries.map(([k, v]) => `${k} = ${prettyValue(v)}`).join(", "))
      : null,
    samples.length
      ? h("details", { style: "margin-top: 10px" },
          h("summary", { class: "muted" }, `Preview ${samples.length} sample ${samples.length === 1 ? "record" : "records"} as the app will see them`),
          ...samples.map((rec) => h("div", { class: "card" }, prettyNode(rec))))
      : null,
  );
}

function renderAlterCollectionCard(op) {
  const diffs = Array.isArray(op.diff_summary) ? op.diff_summary : [];
  const lenses = Array.isArray(op.lenses) ? op.lenses : [];
  const blast = Array.isArray(op.blast_radius) ? op.blast_radius : [];
  const samples = Array.isArray(op.sample_diffs) ? op.sample_diffs : [];
  const verLabel = op.created_collection
    ? `New collection (v${op.to_version || 1})`
    : `v${op.from_version || 1} → v${op.to_version || 2}`;
  return h("div", { class: "card" },
    h("p", {},
      h("strong", {}, "Schema evolution: "),
      h("code", {}, op.collection || ""),
      " ",
      h("span", { class: "pill" }, verLabel),
      typeof op.records_validated === "number"
        ? [" ", h("span", { class: "muted" }, `· ${op.records_validated} record(s) validated`)]
        : null,
      op.records_backfilled > 0
        ? [" ", h("span", { class: "muted" }, `· ${op.records_backfilled} backfilled`)]
        : null),
    diffs.length
      ? h("ul", {}, ...diffs.map((d) => h("li", {}, d)))
      : h("p", { class: "muted" }, "No field changes."),
    lenses.length
      ? [
          h("p", { style: "margin-bottom: 4px" }, h("strong", {}, "Schema lenses")),
          h("ul", {}, ...lenses.map((l) =>
            l.kind === "js_additive"
              ? h("li", {},
                  h("span", { class: "pill" }, l.backfill ? "JS additive (backfill)" : "JS additive (lazy)"),
                  " ",
                  `Computes ${(l.target_fields || []).join(", ")}`)
              : h("li", {},
                  h("span", { class: "pill" }, "Declarative lens"),
                  " ",
                  `${(l.ops || []).map((o) => o.op).join(", ")}`))),
        ]
      : null,
    blast.length
      ? h("div", { class: "banner warn", style: "margin-top: 8px" },
          h("div", {},
            h("strong", {}, "Other apps referencing changed fields"),
            h("ul", {}, ...blast.map((b) => h("li", {}, b.reason || `${b.app_id}: ${b.field}`)))))
      : null,
    samples.length
      ? h("details", { style: "margin-top: 10px" },
          h("summary", { style: "cursor: pointer; font-weight: 600" }, `Sample record diffs (${samples.length})`),
          ...samples.map((s) =>
            h("div", { style: "margin-top: 8px" },
              h("p", { class: "muted" }, h("code", {}, s.path)),
              h("div", { class: "grid" },
                h("div", {}, h("p", { class: "muted" }, "Before"), h("pre", {}, JSON.stringify(s.before, null, 2))),
                h("div", {}, h("p", { class: "muted" }, "After"), h("pre", {}, JSON.stringify(s.after, null, 2)))))))
      : null);
}

function renderOpsPreview(opsList) {
  return opsList.map((op) => {
    if (op.op === "alter_collection") return renderAlterCollectionCard(op);
    if (op.op === "upsert_binding") return renderUpsertBindingPreview(op);
    if (op.op === "sync_app_schema") return renderSchemaMigrationPreview(op);
    if (op.op === "install_app" && op.permissions) {
      return h("div", { class: "card" },
        h("p", {}, h("strong", {}, `Install app: ${op.display_name || ""} ${op.version || ""}`)),
        h("ul", {}, ...op.permissions.map((x) => h("li", {}, x))));
    }
    if (op.op === "mutate_record") {
      return h("div", { class: "card" },
        h("p", {}, h("strong", {}, "Record change: "), h("code", {}, op.path || "")),
        h("div", { class: "grid" },
          op.before ? h("div", {}, h("p", { class: "muted" }, "Before"), h("pre", {}, JSON.stringify(op.before, null, 2))) : null,
          op.after ? h("div", {}, h("p", { class: "muted" }, "After"), h("pre", {}, JSON.stringify(op.after, null, 2))) : null));
    }
    return h("div", { class: "card" }, h("pre", {}, JSON.stringify(op, null, 2)));
  });
}

async function proposalView(id) {
  const p = await api("GET", `proposals/${id}`);
  const reason = h("input", { placeholder: "Optional" });
  let preview;
  if (p.preview && Array.isArray(p.preview.ops)) {
    preview = renderOpsPreview(p.preview.ops);
  } else if (p.kind === "schema_migration" && p.preview) {
    preview = renderSchemaMigrationPreview(p.preview);
  } else if (p.kind === "upsert_binding" && p.preview) {
    preview = renderUpsertBindingPreview(p.preview);
  } else if (p.kind === "app_install" && p.preview && p.preview.permissions) {
    const colls = Array.isArray(p.preview.collections) ? p.preview.collections : [];
    const fd = p.preview.file_diff || null;
    const hasFileDiff = fd && ((fd.added && fd.added.length) || (fd.modified && fd.modified.length) || (fd.removed && fd.removed.length));
    const sbUrl = p.preview.sandbox_preview_url || null;
    preview = h("div", { class: "card" },
      h("p", {},
        `${p.preview.display_name} ${p.preview.version}${p.preview.current_version ? ` (now ${p.preview.current_version})` : ""} will be able to:`,
        p.preview.remixed_from?.app_id ? [" ", h("span", { class: "pill" }, `Remixed from ${p.preview.remixed_from.app_id}`)] : null),
      h("ul", {}, ...p.preview.permissions.map((x) => h("li", {}, x))),
      Array.isArray(p.preview.new_scopes) && p.preview.new_scopes.length
        ? h("p", { class: "banner warn" }, `New permissions in this version: ${p.preview.new_scopes.join(", ")}`)
        : null,
      colls.length
        ? [
            h("p", {}, "Collections it defines:"),
            h("ul", {}, ...colls.map((c) => h("li", {}, h("code", {}, c.name), c.description ? ` — ${c.description}` : ""))),
          ]
        : null,
      hasFileDiff
        ? [
            h("p", { style: "margin-bottom: 4px" }, h("strong", {}, "Changed files")),
            h("div", { class: "diff-list" },
              ...(fd.added || []).map((f) => h("span", { class: "diff-pill added" }, `+ ${f}`)),
              ...(fd.modified || []).map((f) => h("span", { class: "diff-pill modified" }, `~ ${f}`)),
              ...(fd.removed || []).map((f) => h("span", { class: "diff-pill removed" }, `- ${f}`))),
          ]
        : null,
      (p.preview.review || []).length
        ? h("div", { class: "banner warn", style: "margin-top: 10px" }, h("div", {}, h("strong", {}, "The steward's notes"), h("ul", {}, ...p.preview.review.map((n) => h("li", {}, n.message)))))
        : null,
      sbUrl
        ? h("details", { style: "margin-top: 12px" },
            h("summary", { style: "cursor: pointer; font-weight: 600" }, "Try in sandbox"),
            h("div", { class: "row", style: "margin: 8px 0 4px" },
              h("a", { class: "button", href: sbUrl, target: "_blank", rel: "noopener noreferrer" }, "Open sandbox in new tab")),
            h("iframe", { class: "proposal-iframe", src: sbUrl, title: `${p.preview.display_name} sandbox preview` }))
        : null);
  } else {
    const changes = Array.isArray(p.preview) ? p.preview : p.preview && Array.isArray(p.preview.changes) ? p.preview.changes : null;
    if (changes) {
      preview = changes.map((c) =>
        h("div", { class: "card" }, h("p", {}, h("strong", {}, title(c.op)), " ", h("code", {}, c.path)),
          h("div", { class: "grid" },
            c.before ? h("div", {}, h("p", { class: "muted" }, "Before"), h("pre", {}, JSON.stringify(c.before, null, 2))) : null,
            c.after ? h("div", {}, h("p", { class: "muted" }, "After"), h("pre", {}, JSON.stringify(c.after, null, 2))) : null)));
    } else {
      preview = h("pre", {}, JSON.stringify(p.preview, null, 2));
    }
  }
  const proposalAppId = p.preview?.app ? String(p.preview.app).replace(/^apps\//, "") : "";
  show(
    h("p", {}, h("a", { href: "#/proposals" }, "← Proposals")),
    h("h1", {}, p.title),
    h("p", {}, h("span", { class: `pill ${p.state}` }, p.state), " ", h("span", { class: "muted" }, `from ${p.proposer} · ${when(p.create_time)}`)),
    p.summary ? h("p", {}, p.summary) : null,
    h("h2", {}, "What would change"),
    preview,
    p.reason ? h("p", {}, `Reason: ${p.reason}`) : null,
    p.state === "open"
      ? h("div", { class: "card" },
          h("div", { class: "row" },
            h("button", { class: "primary", onclick: action(async () => { await api("POST", `proposals/${id}:approve`, {}); await refreshTypes(); refreshBadges(); route(); }) }, "Approve"),
            h("button", { onclick: action(async () => { await api("POST", `proposals/${id}:reject`, { reason: reason.value }); refreshBadges(); route(); }) }, "Turn down"),
            p.kind === "app_install"
              ? h("button", {
                  onclick: action(async () => {
                    const feedback = reason.value.trim() || "Please revise this proposal.";
                    await api("POST", `proposals/${id}:reject`, { reason: feedback });
                    refreshBadges();
                    const revisePrompt = `Revise proposal "${p.title}" (${p.path}) based on admin feedback: ${feedback}`;
                    location.hash = `#/studio?mode=${proposalAppId ? "change" : "build"}${proposalAppId ? `&app=${encodeURIComponent(proposalAppId)}` : ""}&prompt=${encodeURIComponent(revisePrompt)}`;
                  }),
                }, "Turn down & send feedback to AI")
              : null),
          label("Feedback / why turn it down?", reason))
      : null,
    p.state === "applied" ? h("div", { class: "row" }, h("button", { onclick: action(async () => { await api("POST", `proposals/${id}:revert`, {}); await refreshTypes(); refreshBadges(); route(); }) }, "Undo")) : null,
  );
}

// ---------- outbox ----------

async function outboxView() {
  const [pending, recent, people] = await Promise.all([
    api("GET", "notifications?state=pending"),
    api("GET", "notifications"),
    api("GET", "people?max_page_size=200"),
  ]);
  const names = Object.fromEntries(people.results.map((p) => [p.path, p.display_name]));
  const sent = recent.results.filter((n) => n.state !== "pending").slice(0, 20);
  show(
    h("h1", {}, "Messages to send"),
    h("p", { class: "muted" }, "Apps leave messages here. Copy each one into the text or chat you already use with that person, then mark it sent."),
    pending.results.length
      ? pending.results.map((n) => {
          const text = n.link ? `${n.message}\n${n.link}` : n.message;
          return h("div", { class: "card" },
            h("p", {}, h("strong", {}, `To ${names[n.person] || n.person}`), h("span", { class: "muted" }, ` · from ${n.app.replace("apps/", "")} · ${when(n.create_time)}`)),
            h("pre", {}, text),
            h("div", { class: "row" },
              h("button", { class: "primary", onclick: (e) => copy(text, e.currentTarget) }, "Copy"),
              h("button", { onclick: action(async () => { await api("POST", `notifications/${n.id}:markSent`, {}); refreshBadges(); route(); }) }, "Mark sent")));
        })
      : h("p", {}, "Nothing to send."),
    sent.length ? [h("h2", {}, "Sent"), h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...sent.map((n) => h("tr", {}, h("td", {}, names[n.person] || n.person), h("td", {}, n.message), h("td", {}, h("span", { class: `pill ${n.state === "failed" ? "failed" : ""}` }, n.state === "sent" ? (n.channel === "email" ? "emailed" : "sent") : n.state)))))))] : null,
  );
}

// ---------- settings ----------

async function settingsView(query) {
  const [email, events, steward, aiSettings, aiModels, backupSettings, backups, access, registrySettings] = await Promise.all([
    api("GET", "homestead/email-settings").catch(() => ({})),
    api("GET", "auth-events").catch(() => ({ results: [] })),
    api("GET", "homestead/steward-settings").catch(() => ({ enabled: true, model: { where: "off" } })),
    api("GET", "homestead/ai-settings").catch(() => ({ mode: "off", tiers: { fast: { provider: "off", model: "" }, smart: { provider: "off", model: "" }, vision: { provider: "off", model: "" } } })),
    api("GET", "homestead/ai-models").catch(() => ({ providers: [] })),
    api("GET", "homestead/backup-settings").catch(() => ({})),
    api("GET", "backups").catch(() => ({ results: [] })),
    api("GET", "access-log?days=7").catch(() => ({ results: [] })),
    api("GET", "homestead/registry-settings").catch(() => ({ sources: ["rambleraptor/homestead2"] })),
  ]);
  let regSources = Array.isArray(registrySettings.sources) ? [...registrySettings.sources] : ["rambleraptor/homestead2"];
  const regListEl = h("div");
  const regIn = h("input", { placeholder: "owner/repo (e.g. alice/homestead-apps)" });
  const regOut = h("div");
  const saveRegistrySources = async (nextSources) => {
    regOut.replaceChildren();
    const res = await api("PATCH", "homestead/registry-settings", { sources: nextSources });
    regSources = Array.isArray(res.sources) ? res.sources : nextSources;
    renderRegSources();
  };
  const renderRegSources = () => {
    regListEl.replaceChildren(
      regSources.length
        ? h("div", {}, ...regSources.map((repo) => h("div", { class: "binding-row" },
            h("code", {}, repo),
            h("button", {
              class: "danger",
              onclick: action(async () => {
                await saveRegistrySources(regSources.filter((r) => r !== repo));
              }),
            }, "Remove"))))
        : h("p", { class: "muted" }, "No app registries configured."),
    );
  };
  renderRegSources();
  const folderIn = h("input", { value: backupSettings.folder || "" });
  const backupOut = h("div");
  const verifyKeyIn = h("input", {
    type: "password",
    autocomplete: "off",
    placeholder: "Optional: paste recovery key to also test full decryption",
  });
  const verifyOut = h("div");
  const suggestedBackupFolders = Array.isArray(backupSettings.suggested_folders)
    ? backupSettings.suggested_folders
    : [];
  const stewardOn = h("input", { type: "checkbox", checked: steward.enabled });
  const detectedAiProviders = Array.isArray(aiModels?.providers) ? aiModels.providers : [];
  const detectedLocalModels = detectedAiProviders.flatMap((p) =>
    (Array.isArray(p.models) ? p.models : []).map((m) => ({
      kind: p.kind || "ollama",
      providerName: p.name || "Local",
      baseUrl: p.base_url || "",
      name: typeof m === "string" ? m : m.name,
      vision: Boolean(typeof m === "object" && m.vision),
    })),
  );
  const currentTiers = aiSettings?.tiers || {};
  const localKindIn = h("select", {},
    ...[["ollama", "Ollama"], ["lm_studio", "LM Studio"], ["openai_compat", "OpenAI-compatible"]].map(([v, t]) =>
      h("option", { value: v, selected: (aiSettings?.local_provider?.kind || "ollama") === v }, t)));
  const localUrlIn = h("input", {
    value: aiSettings?.local_provider?.base_url || detectedAiProviders[0]?.base_url || "",
    placeholder: "http://127.0.0.1:11434",
  });
  const configuredKeyProviders = new Set(aiSettings?.configured_key_providers || []);
  const initialCloudKind = aiSettings?.cloud_provider?.kind || "openai";
  const initialAuthMode = initialCloudKind === "openai"
    ? (aiSettings?.cloud_provider?.auth_mode || (aiSettings?.openai_signin?.connected ? "chatgpt_signin" : "api_key"))
    : "api_key";
  const cloudKindIn = h("select", {},
    ...[
      ["openai", "OpenAI (ChatGPT / API)"],
      ["anthropic", "Claude (Anthropic)"],
      ["gemini", "Gemini (Google)"],
      ["openai_compat", "Custom OpenAI-compatible"],
    ].map(([v, t]) =>
      h("option", { value: v, selected: initialCloudKind === v }, t)));
  const openaiAuthModeIn = h("select", {},
    ...[
      ["chatgpt_signin", "Continue with ChatGPT (Plus / Pro plan — no API key)"],
      ["api_key", "OpenAI API key"],
    ].map(([v, t]) =>
      h("option", { value: v, selected: initialAuthMode === v }, t)));
  const cloudBaseUrlIn = h("input", {
    value: aiSettings?.cloud_provider?.base_url || "",
    placeholder: "Optional custom address (leave empty for default)",
  });
  const cloudKeyIn = h("input", {
    type: "password",
    placeholder: configuredKeyProviders.has(initialCloudKind) || aiSettings?.cloud_provider?.has_api_key
      ? "Saved"
      : "Paste your provider API key",
    autocomplete: "off",
  });
  const cloudFastModelIn = h("input", {
    value: currentTiers.fast?.provider === "cloud" ? (currentTiers.fast.model || "") : "",
    placeholder: "e.g. gpt-4o-mini, claude-haiku-4-5, or gemini-2.5-flash",
  });
  const cloudSmartModelIn = h("input", {
    value: currentTiers.smart?.provider === "cloud" ? (currentTiers.smart.model || "") : "",
    placeholder: "e.g. gpt-4o, claude-sonnet-4-6, or gemini-2.5-pro",
  });
  const cloudVisionModelIn = h("input", {
    value: currentTiers.vision?.provider === "cloud" ? (currentTiers.vision.model || "") : "",
    placeholder: "e.g. gpt-4o, claude-sonnet-4-6, or gemini-2.5-flash",
  });
  const makeTierPicker = (tierKey) => {
    const cur = currentTiers[tierKey] || { provider: "off", model: "" };
    const sel = h("select", {}, h("option", { value: "off", selected: cur.provider === "off" }, "Off"));
    let matched = cur.provider === "off";
    for (const m of detectedLocalModels) {
      const val = `local||${m.kind}||${m.baseUrl}||${m.name}`;
      const isCur = cur.provider === "local" && cur.model === m.name;
      if (isCur) matched = true;
      sel.append(h("option", { value: val, selected: isCur }, `${m.providerName} — ${m.name}${m.vision ? " (vision)" : ""}`));
    }
    if (cur.provider === "local" && cur.model && !matched) {
      const val = `local||${aiSettings?.local_provider?.kind || "ollama"}||${aiSettings?.local_provider?.base_url || "http://127.0.0.1:11434"}||${cur.model}`;
      sel.append(h("option", { value: val, selected: true }, `Local — ${cur.model}`));
      matched = true;
    }
    if (cur.provider === "cloud" && cur.model) {
      sel.append(h("option", { value: `cloud||${cur.model}`, selected: true }, `Cloud — ${cur.model}`));
    }
    return sel;
  };
  const fastPicker = makeTierPicker("fast");
  const smartPicker = makeTierPicker("smart");
  const visionPicker = makeTierPicker("vision");
  const aiOut = h("div");
  const computeAiPayloadFromPickers = (overrideLocal) => {
    const parseSel = (sel, manualModel) => {
      const v = sel.value;
      if (v === "off") return { provider: "off", model: "" };
      if (v.startsWith("cloud||")) return { provider: "cloud", model: v.slice(7) };
      const parts = v.split("||");
      return { provider: "local", model: manualModel || parts[3] || "", kind: parts[1], baseUrl: parts[2] };
    };
    const f = parseSel(fastPicker);
    const sm = parseSel(smartPicker);
    const vi = parseSel(visionPicker);
    const chosenLocal = [f, sm, vi].find((x) => x.provider === "local");
    const hasLocal = Boolean(chosenLocal);
    const hasCloud = [f, sm, vi].some((x) => x.provider === "cloud");
    const mode = hasLocal && hasCloud ? "hybrid" : hasLocal ? "local" : hasCloud ? "cloud" : "off";
    const payload = {
      mode,
      tiers: {
        fast: { provider: f.provider, model: f.model },
        smart: { provider: sm.provider, model: sm.model },
        vision: { provider: vi.provider, model: vi.model },
      },
    };
    if (overrideLocal) {
      payload.local_provider = overrideLocal;
    } else if (chosenLocal?.baseUrl) {
      payload.local_provider = { kind: chosenLocal.kind || "ollama", base_url: chosenLocal.baseUrl };
      localKindIn.value = payload.local_provider.kind;
      localUrlIn.value = payload.local_provider.base_url;
    } else if (localUrlIn.value.trim()) {
      payload.local_provider = { kind: localKindIn.value, base_url: localUrlIn.value.trim() };
    }
    return payload;
  };
  const manualLocalModelIn = h("input", {
    value: currentTiers.fast?.provider === "local" ? (currentTiers.fast.model || "") : "",
    placeholder: "e.g. llama3.2",
  });
  const stewardOut = h("div");
  const nameIn = h("input", { value: state.homestead.display_name || "" });
  const choice = (value, head, text) =>
    h("label", { class: "choice" }, h("input", { type: "radio", name: "access", value, checked: state.homestead.remote_access === value, onchange: () => onAccess() }), h("span", {}, h("strong", {}, head), h("br"), h("span", { class: "muted" }, text)));
  const s = email.settings || {};
  const host = h("input", { value: s.smtp_host || "", placeholder: "smtp.example.com" });
  const port = h("input", { value: s.smtp_port || 587, inputmode: "numeric" });
  const user = h("input", { value: s.username || "", autocomplete: "off" });
  const pass = h("input", { type: "password", placeholder: s.smtp_host ? "Unchanged" : "", autocomplete: "new-password" });
  const from = h("input", { value: s.from_address || "", placeholder: "home@example.com" });
  const saved = h("div");
  const fd = state.homestead.front_door || {};
  const relayIn = h("input", { value: fd.relay || "", placeholder: "homestead-relay://front.example:7835?fp=… or front.example:7835" });
  const fdName = h("input", { value: fd.name || "", placeholder: idFromName(state.homestead.display_name || "home").replace(/-homestead$/, "") });
  const fdFp = h("input", { value: fd.fingerprint || "", placeholder: "Filled automatically if you paste a homestead-relay:// link", autocomplete: "off" });
  const manual = h("details", {},
    h("summary", {}, "Use a front door link someone gave you"),
    label("Front door link or address", relayIn, "Paste the homestead-relay://… link printed by the front door, or host:port."),
    label("Your name there", fdName, "Lowercase letters, digits and hyphens."),
    label("Certificate fingerprint (optional with link)", fdFp, "Only needed if you entered host:port by hand."));
  const fdBox = h("div", { class: "card", hidden: state.homestead.remote_access !== "relay" },
    fd.origin
      ? h("p", {}, "Your Homestead is at ", h("strong", {}, fd.origin), ". ", h("a", { href: "#/front-door" }, "Manage the front door"))
      : h("p", {}, h("a", { class: "button primary", href: "#/front-door" }, "Set up a front door")),
    fd.origin ? null : manual);
  const lanHttpsBox = h("div", { class: "card", hidden: state.homestead.remote_access !== "lan_https" },
    state.homestead.lan_https_origin
      ? h("p", {}, "Home Wi-Fi HTTPS is active at ", h("strong", {}, state.homestead.lan_https_origin), ". ", h("a", { href: "#/front-door" }, "Manage Home Wi-Fi HTTPS"))
      : h("p", {}, h("a", { class: "button primary", href: "#/front-door" }, "Set up Home Wi-Fi HTTPS")));
  const onAccess = () => {
    const a = document.querySelector('input[name="access"]:checked');
    fdBox.hidden = !a || a.value !== "relay";
    lanHttpsBox.hidden = !a || a.value !== "lan_https";
  };
  const appearanceOut = h("div");
  const settingsAppearance = appearancePicker({
    initialEmblem: homesteadEmblem(state.homestead),
    initialAccent: state.homestead.accent_color,
    showThemeMode: true,
    onChange: async ({ emblem, accent_color }) => {
      appearanceOut.replaceChildren();
      try {
        state.homestead = await api("PATCH", "homestead", { emblem, accent_color });
        applyTheme(state.homestead);
        toast("Appearance updated", { tone: "ok", duration: 2200 });
        appearanceOut.replaceChildren(h("p", { class: "muted", style: "margin-bottom: 0" }, "Appearance updated."));
      } catch (e) {
        appearanceOut.replaceChildren(errorBox(e));
      }
    },
  });

  const effectiveQuery = query !== undefined && query !== null
    ? query
    : (location.hash.includes("?") ? location.hash.split("?")[1] : "");
  const qParams = new URLSearchParams(effectiveQuery || "");
  let activeTab = qParams.get("tab") || (qParams.get("section") === "agents" ? "ai" : "general");
  if (!["general", "backups", "ai", "security"].includes(activeTab)) activeTab = "general";

  const generalPanel = h("div", { "data-settings-panel": "general", hidden: activeTab !== "general" },
    h("div", { class: "card" },
      label("Name", nameIn),
      h("p", { class: "muted" }, "Who can reach your Homestead"),
      choice("local", "Just this network", "Phones and computers at home. Nothing leaves the house."),
      choice("lan_https", "Home Wi-Fi over HTTPS", "Phones at home with HTTPS and passkeys, without exposing your Homestead to the internet."),
      lanHttpsBox,
      choice("tailscale", "This network and Tailscale", "For family members who have Tailscale set up."),
      choice("relay", "Anywhere, through the front door", "Guests open links from anywhere. The front door passes traffic along and can't read it."),
      fdBox,
      h("div", { class: "row" }, h("button", {
        class: "primary",
        onclick: action(async () => {
          const access = document.querySelector('input[name="access"]:checked');
          const body = { display_name: nameIn.value.trim(), remote_access: access ? access.value : (state.homestead.remote_access || "local") };
          if (body.remote_access === "relay" && !fd.origin) {
            const raw = relayIn.value.trim();
            if (!raw) throw new Error("Set up a front door first.");
            body.front_door = raw.startsWith("homestead-relay://")
              ? { connect_uri: raw, name: fdName.value.trim() }
              : { relay: raw, name: fdName.value.trim(), fingerprint: fdFp.value.trim() };
          }
          state.homestead = await api("PATCH", "homestead", body);
          applyTheme(state.homestead);
          document.title = state.homestead.display_name || "Your Homestead";
          toast("Settings saved", { tone: "ok", duration: 2200 });
          saved.replaceChildren(h("p", {}, "Saved."));
        }),
      }, "Save")),
      saved),
    h("h2", {}, "Appearance"),
    h("div", { class: "card" },
      h("p", { class: "muted", style: "margin-top: 0" }, "Choose the emblem and accent color used across your Homestead's console, Home Launcher, phone icon, apps, and invite pages."),
      settingsAppearance.el,
      appearanceOut),
    await phoneCard(),
    h("h2", {}, "App registries"),
    h("div", { class: "card" },
      h("p", { class: "muted", style: "margin-top: 0" }, "GitHub repositories your Homestead reads when browsing apps. You can add a family or friend group's repository here."),
      regListEl,
      h("div", { class: "row" },
        regIn,
        h("button", {
          onclick: action(async () => {
            const next = regIn.value.trim();
            if (!next) return;
            try {
              await saveRegistrySources([...regSources, next]);
              regIn.value = "";
            } catch (e) {
              regOut.replaceChildren(errorBox(e));
            }
          }),
        }, "Add registry")),
      regOut),
    h("h2", {}, "Email"),
    h("div", { class: "card" },
      h("p", { class: "muted" }, "Optional. With email set up, messages to people with an email address are sent for you."),
      label("Mail server", host), label("Port", port), label("Username", user), label("Password", pass), label("Send from", from),
      h("div", { class: "row" }, h("button", {
        onclick: action(async (ev) => {
          const body = { smtp_host: host.value.trim(), smtp_port: Number(port.value) || 587, username: user.value.trim(), from_address: from.value.trim() };
          if (pass.value) body.password = pass.value;
          await api("PATCH", "homestead/email-settings", body);
          ev.currentTarget.textContent = "Saved";
          toast("Email settings saved", { tone: "ok", duration: 2200 });
        }),
      }, "Save email settings"))),
  );

  const backupsPanel = h("div", { "data-settings-panel": "backups", hidden: activeTab !== "backups" },
    h("h2", { style: "margin-top: 4px" }, "Backups"),
    h("div", { class: "card" },
      backupSettings.recovery_key_set
        ? h("p", {}, backupSettings.last_backup_time ? `Last backup: ${when(backupSettings.last_backup_time)}. ` : "No backups yet. ", "Your Homestead backs itself up every day, encrypted with your recovery key.")
        : h("p", { class: "banner warn" }, "Make a recovery key to turn on backups."),
      suggestedBackupFolders.length
        ? h("div", { style: "margin: 10px 0" },
            h("p", { class: "muted", style: "margin: 0 0 6px" }, "Detected synced cloud folders (1-click off-site encrypted backups):"),
            h("div", { class: "row", style: "margin-top: 0" },
              ...suggestedBackupFolders.map((sf) => h("button", {
                type: "button",
                onclick: action(async () => {
                  const res = await api("PATCH", "homestead/backup-settings", { folder: sf.path, enabled: true });
                  folderIn.value = res.folder || sf.path;
                  backupOut.replaceChildren(
                    h("div", { class: "banner", style: "margin-top: 10px" },
                      `Backups will now save to ${sf.name} (${res.folder || sf.path}).`),
                  );
                }),
              }, `Use ${sf.name}`))))
        : null,
      label("Backup folder", folderIn, "Any folder, such as an external drive or a synced folder. Backups are encrypted."),
      h("div", { class: "row" },
        h("button", { onclick: action(async (ev) => { await api("PATCH", "homestead/backup-settings", { folder: folderIn.value.trim() }); ev.currentTarget.textContent = "Saved"; toast("Backup folder saved", { tone: "ok" }); }) }, "Save folder"),
        backupSettings.recovery_key_set ? h("button", { class: "primary", onclick: action(async () => { await api("POST", "homestead:backup", {}); toast("Backup created", { tone: "ok" }); route(); }) }, "Back up now") : null,
        h("button", {
          onclick: action(async () => {
            if (backupSettings.recovery_key_set && !confirm("Make a new recovery key? Backups made before this need the old key.")) return;
            const r = await api("POST", "homestead:createRecoveryKey", {});
            backupOut.replaceChildren(h("div", { class: "card" }, h("p", {}, "Your new recovery key. Write it down; it's shown only now."), h("pre", { class: "key" }, r.recovery_key), h("button", { onclick: (e) => copy(r.recovery_key, e.currentTarget) }, "Copy")));
          }),
        }, backupSettings.recovery_key_set ? "Make a new recovery key" : "Make a recovery key")),
      backupOut,
      h("div", { style: "margin-top: 14px; padding-top: 12px; border-top: 1px solid var(--line-soft)" },
        label("Test latest backup", verifyKeyIn, "Leave empty to check the latest encrypted backup file header, or paste your recovery key to test full decryption and database health without touching live data."),
        h("div", { class: "row" },
          h("button", {
            type: "button",
            onclick: action(async () => {
              verifyOut.replaceChildren(h("p", { class: "muted" }, "Testing latest backup…"));
              const key = verifyKeyIn.value.trim();
              const r = await api("POST", "homestead:verifyBackup", key ? { recovery_key: key } : {});
              const sizeNote = r.size_bytes ? ` (${(r.size_bytes / 1048576).toFixed(2)} MB)` : "";
              const head = r.ok
                ? (r.decrypted_ok ? "Backup check passed (decrypted & database healthy)" : "Backup file check passed")
                : "Backup check failed";
              verifyOut.replaceChildren(
                h("div", { class: r.ok ? "banner" : "banner warn", style: "margin-top: 10px; display: block" },
                  h("strong", {}, head),
                  r.backup_name ? h("span", { class: "muted" }, ` · ${r.backup_name}${sizeNote}`) : null,
                  r.detail ? h("p", { style: "margin: 4px 0 0" }, r.detail) : null),
              );
            }),
          }, "Test latest backup")),
        verifyOut),
      backups.results.length
        ? h("div", { class: "table", style: "margin-top: 14px" }, h("table", {}, h("tbody", {}, ...backups.results.slice(0, 10).map((b) => h("tr", {}, h("td", {}, when(b.create_time)), h("td", { class: "muted" }, `${(b.size_bytes / 1048576).toFixed(1)} MB`), h("td", {}, h("a", { href: `/v1/backups/${encodeURIComponent(b.name)}:download` }, "Download")))))))
        : null),
  );

  const securityPanel = h("div", { "data-settings-panel": "security", hidden: activeTab !== "security" },
    h("h2", { style: "margin-top: 4px" }, "What apps and guests used this week"),
    access.results.length
      ? h("div", { class: "table" }, h("table", {}, h("thead", {}, h("tr", {}, h("th", {}, "Day"), h("th", {}, "Who"), h("th", {}, "What"), h("th", {}, "Read"), h("th", {}, "Changed"))),
          h("tbody", {}, ...access.results.slice(0, 50).map((a) => h("tr", {}, h("td", {}, a.day), h("td", {}, a.principal), h("td", {}, title(a.collection)), h("td", {}, a.reads), h("td", {}, a.writes))))))
      : emptyState({ icon: "📊", title: "No recent app activity", detail: "When family apps or guests read or change data, a 7-day summary will appear here." }),
    h("h2", {}, "Sign-ins and access changes"),
    events.results.length
      ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...events.results.slice(0, 50).map((e) => h("tr", {}, h("td", { class: "muted" }, when(e.create_time)), h("td", {}, e.actor), h("td", {}, words(e.action.replace(".", " "))), h("td", {}, e.target))))))
      : emptyState({ icon: "🔒", title: "No sign-in events yet", detail: "Sign-ins, passkey additions, and access changes are logged here." }),
  );

  const aiPanel = h("div", { "data-settings-panel": "ai", hidden: activeTab !== "ai" },
    h("h2", { id: "agents", style: "margin-top: 4px" }, "AI assistants"),
    await agentsCard(),
    h("h2", {}, "Agent tasks"),
    await agentTasksSection(),
    h("h2", {}, "AI models"),
    h("div", { class: "card" },
      h("p", { class: "muted", style: "margin-top: 0" }, "Your connected AI assistants (like Claude or ChatGPT) work on their own without configuring anything here. This setting powers smart features inside apps on your Homestead — like sorting groceries or reading receipts — and helps the steward word merge suggestions."),
      detectedLocalModels.length
        ? h("div", { class: "steward-detected" },
            h("p", { style: "margin: 0 0 8px" }, h("strong", {}, "Detected on this computer — no API key needed")),
            h("div", { class: "row", style: "margin-bottom: 10px" },
              h("button", {
                type: "button",
                onclick: () => {
                  const first = detectedLocalModels[0];
                  const firstVision = detectedLocalModels.find((m) => m.vision);
                  if (first) {
                    const v = `local||${first.kind}||${first.baseUrl}||${first.name}`;
                    fastPicker.value = v;
                    smartPicker.value = v;
                  }
                  if (firstVision) {
                    visionPicker.value = `local||${firstVision.kind}||${firstVision.baseUrl}||${firstVision.name}`;
                  }
                },
              }, "Auto-pick detected local models")))
        : h("p", { class: "muted" }, "No local models detected on this computer (Ollama or LM Studio). Apps work normally without AI, or you can install Ollama for private in-app AI with no API key."),
      label("Fast tier (tagging, sorting, steward wording)", fastPicker),
      label("Smart tier (drafting, complex extraction)", smartPicker),
      label("Vision tier (scanned receipts, photos, PDFs)", visionPicker),
      h("div", { class: "row" },
        h("button", {
          class: "primary",
          onclick: action(async (ev) => {
            aiOut.replaceChildren();
            const payload = computeAiPayloadFromPickers(null);
            await api("PATCH", "homestead/ai-settings", payload);
            ev.currentTarget.textContent = "Saved";
            aiOut.replaceChildren(h("p", { class: "muted", style: "margin-bottom: 0" }, "AI model settings saved."));
          }),
        }, "Save AI models"),
        h("button", {
          type: "button",
          onclick: action(async () => {
            aiOut.replaceChildren(h("p", { class: "muted" }, "Testing configured AI model…"));
            const testTier = fastPicker.value !== "off" ? "fast" : smartPicker.value !== "off" ? "smart" : "vision";
            const r = await api("POST", "homestead/ai-settings:test", { tier: testTier });
            aiOut.replaceChildren(
              h("div", { class: r.ok ? "banner" : "banner warn", style: "margin-top: 10px; display: block" },
                h("strong", {}, r.ok ? `AI test passed (${r.model || r.tier})` : "AI test failed"),
                r.ok
                  ? h("p", { style: "margin: 4px 0 0" }, `Tier: ${r.tier} · Provider: ${r.provider_kind} · ${r.latency_ms} ms`)
                  : h("p", { style: "margin: 4px 0 0" }, r.error || "Could not reach the configured AI model.")),
            );
          }),
        }, "Test")),
      h("details", { style: "margin-top: 12px" },
        h("summary", { class: "muted" }, "Manual local model address"),
        label("Local runtime", localKindIn),
        label("Model address (this computer or home network)", localUrlIn),
        label("Model name for Fast tier", manualLocalModelIn),
        h("div", { class: "row" },
          h("button", {
            type: "button",
            onclick: action(async (ev) => {
              const url = localUrlIn.value.trim();
              const model = manualLocalModelIn.value.trim();
              if (!url || !model) {
                aiOut.replaceChildren(h("p", { class: "banner warn" }, "Enter both a local address and a model name."));
                return;
              }
              await api("PATCH", "homestead/ai-settings", {
                mode: aiSettings?.mode === "cloud" || aiSettings?.mode === "hybrid" ? "hybrid" : "local",
                local_provider: { kind: localKindIn.value, base_url: url },
                tiers: { fast: { provider: "local", model } },
              });
              ev.currentTarget.textContent = "Saved";
              settingsView();
            }),
          }, "Save local address"))),
      (() => {
        const cloudDynamic = h("div");
        const cloudModelSuggestions = h("div", { class: "row", style: "margin: 6px 0 10px; flex-wrap: wrap" });
        const siwcStatusOut = h("div");
        let siwcPollTimer = null;
        const stopSiwcPoll = () => {
          if (siwcPollTimer) {
            clearInterval(siwcPollTimer);
            siwcPollTimer = null;
          }
        };
        const applyModelDefaults = (fast, smart, vision) => {
          if (fast) cloudFastModelIn.value = fast;
          if (smart) cloudSmartModelIn.value = smart;
          if (vision) cloudVisionModelIn.value = vision;
        };
        const fillSuggestions = (models, kind) => {
          cloudModelSuggestions.replaceChildren();
          if (!models || !models.length) return;
          cloudModelSuggestions.append(
            h("span", { class: "muted", style: "font-size: 13px; margin-right: 4px" }, "Quick pick:"),
            ...models.slice(0, 6).map((m) =>
              h("button", {
                type: "button",
                style: "padding: 4px 10px; min-height: 30px; font-size: 13px",
                onclick: () => {
                  const id = m.id;
                  if (m.tier === "fast" || !cloudFastModelIn.value.trim()) {
                    cloudFastModelIn.value = id;
                  }
                  if (m.tier === "smart" || !cloudSmartModelIn.value.trim()) {
                    cloudSmartModelIn.value = id;
                  }
                  if (!cloudVisionModelIn.value.trim()) {
                    cloudVisionModelIn.value = id;
                  }
                  if (kind === "openai" && openaiAuthModeIn.value === "chatgpt_signin") {
                    cloudFastModelIn.value = id;
                    cloudSmartModelIn.value = id;
                    cloudVisionModelIn.value = id;
                  }
                },
              }, m.display_name || m.id)),
          );
        };
        const loadCloudModels = async () => {
          const kind = cloudKindIn.value;
          const authMode = kind === "openai" ? openaiAuthModeIn.value : "api_key";
          try {
            const r = await api("GET", `homestead/ai-settings/cloud-models?provider=${encodeURIComponent(kind)}&auth_mode=${encodeURIComponent(authMode)}`);
            fillSuggestions(r.models || [], kind);
            if (r.error && authMode === "chatgpt_signin") {
              siwcStatusOut.replaceChildren(h("p", { class: "muted" }, r.error));
            }
          } catch {
            cloudModelSuggestions.replaceChildren();
          }
        };
        const startChatGptSignIn = async (opts = {}) => {
          stopSiwcPoll();
          siwcStatusOut.replaceChildren(h("p", { class: "muted" }, "Starting Sign in with ChatGPT…"));
          try {
            const started = await api("POST", "homestead/ai-settings/openai-signin:start", opts);
            window.open(started.authorize_url, "_blank", "noopener,noreferrer");
            siwcStatusOut.replaceChildren(
              h("div", { class: "banner", style: "margin-top: 8px; display: block" },
                h("strong", {}, "Finish signing in with ChatGPT in the browser tab"),
                h("p", { style: "margin: 4px 0 8px" }, "Allow 'Use your ChatGPT plan' when prompted. Homestead is waiting for the local callback…"),
                h("a", { href: started.authorize_url, target: "_blank", rel: "noopener noreferrer" }, "Open ChatGPT sign-in tab again")),
            );
            siwcPollTimer = setInterval(async () => {
              try {
                const st = await api("GET", "homestead/ai-settings/openai-signin");
                if (st.attempt && st.attempt.attempt_id === started.attempt_id) {
                  if (st.attempt.state === "completed") {
                    stopSiwcPoll();
                    settingsView();
                  } else if (st.attempt.state === "failed") {
                    stopSiwcPoll();
                    siwcStatusOut.replaceChildren(errorBox(new Error(st.attempt.error || "Sign in with ChatGPT did not complete.")));
                  }
                }
              } catch {
                stopSiwcPoll();
              }
            }, 1500);
          } catch (e) {
            siwcStatusOut.replaceChildren(errorBox(e));
          }
        };
        const renderCloudAuth = () => {
          const kind = cloudKindIn.value;
          const authMode = kind === "openai" ? openaiAuthModeIn.value : "api_key";
          const siwc = aiSettings?.openai_signin || {};
          const hasSavedKey = configuredKeyProviders.has(kind)
            || (aiSettings?.cloud_provider?.kind === kind && Boolean(aiSettings?.cloud_provider?.has_api_key));
          cloudKeyIn.placeholder = hasSavedKey ? "Saved (leave blank to keep)" : "Paste your provider API key";

          const nodes = [];
          if (kind === "openai") {
            nodes.push(label("OpenAI sign-in method", openaiAuthModeIn));
            if (authMode === "chatgpt_signin") {
              if (siwc.connected) {
                const prof = siwc.active_profile || {};
                const profiles = Array.isArray(siwc.profiles) ? siwc.profiles : [];
                nodes.push(
                  h("div", { class: siwc.sharing_enabled ? "banner" : "banner warn", style: "margin: 8px 0 12px; display: block" },
                    h("div", { class: "row" },
                      h("strong", {}, prof.email || "ChatGPT account connected"),
                      h("span", { class: "badge" }, siwc.sharing_enabled ? "Using ChatGPT plan" : "Plan usage off")),
                    h("p", { class: "muted", style: "margin: 6px 0 8px" }, siwc.sharing_enabled
                      ? "Eligible AI requests run through OpenAI's official Responses API using your ChatGPT Plus or Pro plan allowance."
                      : "You signed in, but 'Use your ChatGPT plan' was not enabled. Click Enable plan usage below or switch to an OpenAI API key."),
                    h("div", { class: "row" },
                      !siwc.sharing_enabled
                        ? h("button", {
                          type: "button",
                          class: "primary",
                          onclick: action(() => startChatGptSignIn({ profile_id: prof.client_id, force_consent: true })),
                        }, "Enable plan usage")
                        : h("button", {
                          type: "button",
                          onclick: action(async () => { await loadCloudModels(); }),
                        }, "Load ChatGPT models"),
                      h("a", {
                        href: siwc.manage_usage_url || "https://chatgpt.com/#settings/Usage",
                        target: "_blank",
                        rel: "noopener noreferrer",
                        class: "button",
                      }, "Manage usage"),
                      h("button", {
                        type: "button",
                        onclick: action(() => startChatGptSignIn({ new_profile: true })),
                      }, "Add account"),
                      h("button", {
                        type: "button",
                        class: "danger",
                        onclick: action(async () => {
                          await api("POST", "homestead/ai-settings/openai-signin:signOut", {});
                          settingsView();
                        }),
                      }, "Sign out")),
                    profiles.length > 1
                      ? h("div", { class: "row", style: "margin-top: 8px" },
                        h("span", { class: "muted", style: "font-size: 13px" }, "Switch account:"),
                        ...profiles.map((p) =>
                          h("button", {
                            type: "button",
                            style: "padding: 4px 10px; min-height: 30px; font-size: 13px",
                            disabled: p.active ? true : undefined,
                            onclick: action(async () => {
                              await api("POST", "homestead/ai-settings/openai-signin:select", { client_id: p.client_id });
                              settingsView();
                            }),
                          }, p.email || p.client_id)))
                      : null),
                );
              } else {
                nodes.push(
                  h("div", { class: "banner", style: "margin: 8px 0 12px; display: block" },
                    h("strong", {}, "Connect your ChatGPT Plus or Pro plan"),
                    h("p", { class: "muted", style: "margin: 4px 0 10px" }, "Uses OpenAI's official open-source Sign in with ChatGPT flow—no API key needed. You control Homestead's weekly usage cap in ChatGPT Settings."),
                    h("div", { class: "row" },
                      h("button", {
                        type: "button",
                        class: "primary",
                        onclick: action(() => startChatGptSignIn({})),
                      }, "Continue with ChatGPT"))),
                );
              }
              nodes.push(siwcStatusOut);
            } else {
              nodes.push(
                label("OpenAI API key", cloudKeyIn, hasSavedKey ? "An OpenAI API key is saved in local 0600 storage. Leave blank to keep it." : "Stored only on this computer (0600); never included in backups or shared with apps."),
                h("div", { class: "row", style: "margin-bottom: 10px" },
                  h("button", {
                    type: "button",
                    style: "padding: 4px 10px; min-height: 30px; font-size: 13px",
                    onclick: () => applyModelDefaults("gpt-4o-mini", "gpt-4o", "gpt-4o"),
                  }, "Use OpenAI defaults (gpt-4o-mini / gpt-4o)")),
              );
            }
          } else if (kind === "anthropic") {
            nodes.push(
              label("Anthropic API key", cloudKeyIn, hasSavedKey ? "An Anthropic API key is saved in local 0600 storage. Leave blank to keep it." : "Write-only; stored only on this computer and never included in backups."),
              h("p", { class: "muted", style: "margin: -4px 0 10px; font-size: 13px" }, "Have Claude Pro or Max? Connect Claude Desktop or Claude Code via MCP below to use your subscription—Anthropic requires an API key for background in-app AI."),
              h("div", { class: "row", style: "margin-bottom: 10px" },
                h("button", {
                  type: "button",
                  style: "padding: 4px 10px; min-height: 30px; font-size: 13px",
                  onclick: () => applyModelDefaults("claude-haiku-4-5", "claude-sonnet-4-6", "claude-sonnet-4-6"),
                }, "Use Claude defaults (Haiku 4.5 / Sonnet 4.6)")),
            );
          } else if (kind === "gemini") {
            nodes.push(
              label("Gemini API key (Google AI Studio)", cloudKeyIn, hasSavedKey ? "A Gemini API key is saved in local 0600 storage. Leave blank to keep it." : "Free tier available from Google AI Studio. Stored only on this computer; never in backups."),
              h("p", { class: "muted", style: "margin: -4px 0 10px; font-size: 13px" }, "Using Gemini CLI? Connect it via MCP or ACP—Google requires a Gemini API key (free tier available) for background in-app AI."),
              h("div", { class: "row", style: "margin-bottom: 10px" },
                h("button", {
                  type: "button",
                  style: "padding: 4px 10px; min-height: 30px; font-size: 13px",
                  onclick: () => applyModelDefaults("gemini-2.5-flash", "gemini-2.5-pro", "gemini-2.5-flash"),
                }, "Use Gemini defaults (2.5 Flash / 2.5 Pro)")),
            );
          } else {
            nodes.push(
              label("API key", cloudKeyIn, hasSavedKey ? "A key is saved in local 0600 storage. Leave blank to keep it." : "Write-only; never shown again after saving."),
              label("Custom endpoint URL", cloudBaseUrlIn),
            );
          }
          if (kind !== "openai_compat" && authMode !== "chatgpt_signin") {
            nodes.push(
              h("details", { style: "margin: 4px 0 10px" },
                h("summary", { class: "muted", style: "font-size: 13px" }, "Custom endpoint URL (optional)"),
                label("Endpoint URL", cloudBaseUrlIn)),
            );
          }
          cloudDynamic.replaceChildren(...nodes);
          loadCloudModels();
        };
        cloudKindIn.addEventListener("change", renderCloudAuth);
        openaiAuthModeIn.addEventListener("change", renderCloudAuth);
        renderCloudAuth();

        return h("details", {
          style: "margin-top: 12px",
          open: (aiSettings?.mode === "cloud" || aiSettings?.mode === "hybrid" || aiSettings?.openai_signin?.connected) ? true : undefined,
        },
          h("summary", { class: "muted" }, "Cloud AI: OpenAI (ChatGPT / API), Claude, or Gemini"),
          h("p", { class: "muted" }, "Optional. Credentials stay in a local 0600 file on this computer and are never included in backups or shared with apps."),
          label("Cloud provider", cloudKindIn),
          cloudDynamic,
          cloudModelSuggestions,
          label("Fast tier cloud model (optional)", cloudFastModelIn),
          label("Smart tier cloud model (optional)", cloudSmartModelIn),
          label("Vision tier cloud model (optional)", cloudVisionModelIn),
          h("div", { class: "row" },
            h("button", {
              type: "button",
              class: "primary",
              onclick: action(async (ev) => {
                const kind = cloudKindIn.value;
                const authMode = kind === "openai" ? openaiAuthModeIn.value : "api_key";
                const cloudProvider = { kind, auth_mode: authMode };
                if (cloudBaseUrlIn.value.trim()) cloudProvider.base_url = cloudBaseUrlIn.value.trim();
                if (authMode === "api_key" && cloudKeyIn.value.trim()) {
                  cloudProvider.api_key = cloudKeyIn.value.trim();
                }
                const tiers = {};
                if (cloudFastModelIn.value.trim()) tiers.fast = { provider: "cloud", model: cloudFastModelIn.value.trim() };
                if (cloudSmartModelIn.value.trim()) tiers.smart = { provider: "cloud", model: cloudSmartModelIn.value.trim() };
                if (cloudVisionModelIn.value.trim()) tiers.vision = { provider: "cloud", model: cloudVisionModelIn.value.trim() };
                const keepLocal = fastPicker.value.startsWith("local||") || smartPicker.value.startsWith("local||") || visionPicker.value.startsWith("local||");
                await api("PATCH", "homestead/ai-settings", {
                  mode: keepLocal ? "hybrid" : "cloud",
                  cloud_provider: cloudProvider,
                  tiers,
                });
                ev.currentTarget.textContent = "Saved";
                settingsView();
              }),
            }, "Save cloud provider")));
      })(),
      aiOut),
    h("h2", {}, "The steward"),
    h("div", { class: "card" },
      h("p", { class: "muted", style: "margin-top: 0" }, "The steward looks for duplicate records every six hours and suggests merges. Nothing changes until you approve. When a Fast AI model is configured above, it words suggestions in plain language; otherwise it uses rules only."),
      h("label", { class: "choice" }, stewardOn, h("span", {}, "Look for duplicates")),
      h("div", { class: "row" },
        h("button", {
          onclick: action(async (ev) => {
            await api("PATCH", "homestead/steward-settings", { enabled: stewardOn.checked });
            ev.currentTarget.textContent = "Saved";
          }),
        }, "Save steward settings"),
        h("button", {
          onclick: action(async () => {
            const r = await api("POST", "homestead:runSteward", {});
            stewardOut.replaceChildren(h("p", {}, r.proposed.length ? `Suggested ${r.proposed.length} merge${r.proposed.length === 1 ? "" : "s"}. ` : "Nothing new to suggest. ", r.proposed.length ? h("a", { href: "#/proposals" }, "Review") : null));
            refreshBadges();
          }),
        }, "Look now")),
      stewardOut),
  );

  const panels = {
    general: generalPanel,
    backups: backupsPanel,
    ai: aiPanel,
    security: securityPanel,
  };
  const tabDefs = [
    ["general", "General"],
    ["backups", "Backups"],
    ["ai", "AI & Assistants"],
    ["security", "Security & Activity"],
  ];
  const tabButtons = {};
  const selectTab = (tabId) => {
    activeTab = tabId;
    try {
      history.replaceState(null, "", `#/settings?tab=${encodeURIComponent(tabId)}`);
    } catch { /* ignore */ }
    for (const [id, panel] of Object.entries(panels)) {
      panel.hidden = id !== tabId;
    }
    for (const [id, btn] of Object.entries(tabButtons)) {
      btn.classList.toggle("active", id === tabId);
      btn.setAttribute("aria-selected", id === tabId ? "true" : "false");
    }
  };
  const tabBar = h(
    "div",
    { class: "tabs", role: "tablist", "aria-label": "Settings sections" },
    ...tabDefs.map(([id, lbl]) => {
      const btn = h("button", {
        type: "button",
        class: `tab-btn${activeTab === id ? " active" : ""}`,
        role: "tab",
        "aria-selected": activeTab === id ? "true" : "false",
        onclick: () => selectTab(id),
      }, lbl);
      tabButtons[id] = btn;
      return btn;
    }),
  );

  show(
    h("h1", {}, "Settings"),
    tabBar,
    generalPanel,
    backupsPanel,
    aiPanel,
    securityPanel,
  );
  if (qParams.get("section") === "agents") {
    selectTab("ai");
    const el = document.getElementById("agents");
    if (el) el.scrollIntoView({ behavior: "smooth", block: "start" });
  }
}

boot();

// ---------- front door ----------

const REGIONS = [["sfo3", "San Francisco"], ["nyc1", "New York"], ["ams3", "Amsterdam"], ["fra1", "Frankfurt"], ["sgp1", "Singapore"]];

async function frontDoorView(query) {
  const params = new URLSearchParams(query || "");
  const deepRelay = params.get("relay");
  if (deepRelay && deepRelay.startsWith("homestead-relay://")) {
    state.fdProvider = "shared";
    state.fdPrefillUri = deepRelay;
  }
  const [fd, ts, lanHttps] = await Promise.all([
    api("GET", "homestead/front-door"),
    api("GET", "homestead/tailscale").catch(() => null),
    api("GET", "homestead/lan-https").catch(() => null),
  ]);
  const job = fd.job || {};
  const parts = [h("p", {}, h("a", { href: "#/settings" }, "← Settings")), h("h1", {}, "Remote access & front door")];
  parts.push(h("p", { class: "muted" }, "Choose how family and guests reach your Homestead—at home on Wi-Fi, over Tailscale, or from anywhere through a front door."));

  if (lanHttps && lanHttps.enabled) {
    const modeLabel = lanHttps.mode === "cloudflare"
      ? "Cloudflare DNS-only (private Wi-Fi IP, zero relay traffic)"
      : lanHttps.mode === "dns_helper"
        ? "LAN DNS helper (private Wi-Fi IP, zero relay traffic)"
        : "Self-signed local Homestead CA (offline)";
    const testOut = h("div");
    const phoneOut = h("div");
    const meId = (state.me && state.me.principal || "").replace("people/", "");
    parts.push(h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Home Wi-Fi HTTPS is active"),
      h("p", {}, "Your Homestead answers over trusted local HTTPS at ", h("strong", {}, lanHttps.origin || ""), "."),
      h("p", { class: "muted", style: "margin: 4px 0 10px" }, `${modeLabel}. 100% of app traffic stays inside your home Wi-Fi—enabling Face ID / Touch ID passkeys, service workers, and installable web apps on phones.`),
      h("div", { class: "row" },
        h("button", {
          class: "primary",
          onclick: action(async () => {
            testOut.replaceChildren(h("p", { class: "muted" }, "Testing Home Wi-Fi HTTPS…"));
            const r = await api("POST", "homestead/lan-https:test", {});
            testOut.replaceChildren(h("div", { class: r.ok ? "banner" : "banner warn", style: "margin-top: 10px" }, r.detail || (r.ok ? "Verified." : "Check failed.")));
          }),
        }, "Test HTTPS"),
        lanHttps.ca_cert_url ? h("a", { class: "button", href: lanHttps.ca_cert_url }, "Download Local CA (.crt)") : null,
        meId ? h("button", {
          onclick: action(async () => {
            const inv = await api("POST", "invites", { person: `people/${meId}` });
            phoneOut.replaceChildren(h("h2", {}, "Sign in on your phone"), inviteCard(inv));
          }),
        }, "Sign in on your phone (QR)") : null,
        h("button", {
          class: "danger",
          onclick: action(async () => {
            await api("POST", "homestead/lan-https:disable", {});
            state.homestead = await api("GET", "homestead");
            route();
          }),
        }, "Turn off Home Wi-Fi HTTPS")),
      testOut,
      phoneOut));
  } else if (state.homestead.lan_origin) {
    parts.push(h("div", { class: "card" },
      h("strong", {}, "Home Wi-Fi is already ready"),
      h("p", { class: "muted", style: "margin: 6px 0 0" }, "Phones on the same Wi-Fi can open ", h("code", {}, state.homestead.lan_origin), " with zero setup (and sign in using a 6-digit code). Turn on Home Wi-Fi HTTPS below for Face ID passkeys and installable PWAs on Wi-Fi.")));
  }

  if (job.state === "running") {
    parts.push(h("div", { class: "card" },
      h("h2", {}, job.action === "remove" ? "Taking it down…" : "Setting it up…"),
      h("ol", {}, ...(job.steps || []).map((st, i, all) => h("li", {}, st, i === all.length - 1 ? " …" : " ✓"))),
      h("p", { class: "muted" }, "This can take a minute or two. You can leave this page.")));
    show(...parts);
    setTimeout(() => { if (location.hash.startsWith("#/front-door")) route(); }, 1500);
    return;
  }
  if (job.state === "failed") {
    parts.push(h("div", { class: "banner warn" }, h("div", {}, h("strong", {}, "Setup didn't finish. "), job.error || "")));
  }
  if (job.state === "done") {
    if (job.restart_needed) {
      parts.push(h("div", { class: "banner" }, job.action === "remove" ? "The front door is gone. Quit and reopen Homestead to finish." : "Your front door is ready. Quit and reopen Homestead to start using it."));
    } else if (job.action === "set_up") {
      parts.push(h("div", { class: "banner" }, "Your front door is live — no restart needed."));
    } else if (job.action === "remove") {
      parts.push(h("div", { class: "banner" }, "The front door has been removed. Your Homestead is back to local network only."));
    }
  }

  if (ts && ts.active && !fd.kind) {
    const tsOut = h("div");
    parts.push(h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Tailscale is active"),
      ts.origin ? h("p", {}, "Your Homestead is at ", h("strong", {}, ts.origin), " on your tailnet (HTTPS, no relay, no domain needed).") : null,
      h("p", { class: "muted" }, "Great for the console, passkeys, and phone apps anywhere on your Tailscale network. For installed web apps on phones, use Home Wi-Fi or a front door so each app keeps its own isolated address."),
      h("div", { class: "row" }, h("button", {
        class: "danger",
        onclick: action(async () => {
          await api("POST", "homestead/tailscale:disable", {});
          state.homestead = await api("GET", "homestead");
          route();
        }),
      }, "Turn off Tailscale")),
      tsOut));
  }

  if (fd.kind) {
    const st = fd.status || {};
    const words = { connected: "Open", connecting: "Connecting…", error: "Not working" };
    const tokenIn = h("input", { type: "password", autocomplete: "off", placeholder: "Only if the saved one stopped working" });
    const testOut = h("div");
    const phoneOut = h("div");
    const meId = (state.me && state.me.principal || "").replace("people/", "");
    parts.push(h("div", { class: "card" },
      h("p", {}, "Your Homestead is at ", h("strong", {}, fd.origin), "."),
      h("p", {}, fd.provider === "cloudflare" ? "Through Cloudflare Tunnel." : fd.provider === "digitalocean" ? `On your DigitalOcean server${fd.server ? ` (${fd.server.ip}, ${fd.server.region})` : ""}.` : "Through a shared front door."),
      fd.active_origin !== fd.origin
        ? h("p", { class: "muted" }, "Not in use yet: quit and reopen Homestead.")
        : h("p", {}, "Status: ", h("strong", {}, words[st.state] || st.state || "Off"), st.error ? ` (${st.error})` : "", st.certificate_error ? `. Certificate: ${st.certificate_error}` : ""),
      fd.caa_record ? h("p", { class: "muted" }, "Certificate lock (CAA): ", h("code", {}, fd.caa_record)) : null,
      h("div", { class: "row" },
        h("button", {
          class: "primary",
          onclick: action(async () => {
            testOut.replaceChildren(h("p", { class: "muted" }, "Testing from the Internet…"));
            const r = await api("POST", "homestead/front-door:test", {});
            testOut.replaceChildren(
              h("div", { class: r.ok ? "banner" : "banner warn", style: "margin-top: 10px; display: block" },
                h("div", {}, r.detail || (r.ok ? "Connected." : "Not reachable yet.")),
                !r.ok ? h("p", { style: "margin: 6px 0 0; font-size: 13px" }, "Waiting for DNS to finish propagating (usually 30–60 seconds)… Try testing again in a moment.") : null),
            );
          }),
        }, "Test connection"),
        meId ? h("button", {
          onclick: action(async () => {
            const inv = await api("POST", "invites", { person: `people/${meId}` });
            phoneOut.replaceChildren(h("h2", {}, "Sign in on your phone"), inviteCard(inv));
          }),
        }, "Sign in on your phone (QR)") : null),
      testOut,
      phoneOut,
      fd.provider === "digitalocean" ? label("DigitalOcean token (for removal)", tokenIn) : null,
      h("div", { class: "row" }, h("button", {
        class: "danger",
        onclick: action(async () => {
          const what = fd.provider === "digitalocean" ? "This deletes the server and its DNS records." : fd.provider === "cloudflare" ? "This deletes the tunnel and its DNS records." : "";
          if (!confirm(`Remove the front door? ${what} Family and guests outside your home won't be able to reach your Homestead.`)) return;
          const body = tokenIn.value ? { api_token: tokenIn.value.trim() } : {};
          await api("POST", "homestead/front-door:remove", body);
          state.homestead = await api("GET", "homestead");
          route();
        }),
      }, "Remove the front door"))));

    const policyVal = fd.policy || "apps_and_shares";
    const remoteBlocked = !!(state.me && state.me.via_front_door);
    const policySel = h("select", { disabled: remoteBlocked },
      h("option", { value: "apps_and_shares", selected: policyVal === "apps_and_shares" }, "Apps & guest shares only (Recommended — admin controls stay on home network)"),
      h("option", { value: "shares_only", selected: policyVal === "shares_only" }, "Guest shares only (Only invite links and shared pages cross the front door)"),
      h("option", { value: "full_remote", selected: policyVal === "full_remote" }, "Full remote access (Allows remote admin with passkey confirmation)"));
    const policyOut = h("div");
    parts.push(h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Front-door protection"),
      h("p", { class: "muted", style: "margin-top: 0" }, "Control what can cross your public front door. By default, backups, app installs, invites, and settings stay strictly on your home network even if someone signs in remotely."),
      remoteBlocked
        ? h("p", { class: "muted" }, "Front-door protection settings can only be changed on your home network.")
        : null,
      label("Access through the front door", policySel),
      h("div", { class: "row" },
        !remoteBlocked
          ? h("button", {
              class: "primary",
              onclick: action(async () => {
                await api("PATCH", "homestead/front-door", { policy: policySel.value });
                policyOut.replaceChildren(h("p", { class: "muted" }, "Saved."));
                route();
              }),
            }, "Save protection policy")
          : null,
        !remoteBlocked && policyVal === "apps_and_shares" && !fd.remote_admin_until
          ? h("button", {
              onclick: action(async () => {
                await api("POST", "homestead/front-door:unlockRemoteAdmin", { minutes: 15 });
                route();
              }),
            }, "Unlock remote admin for 15 min")
          : null,
        !remoteBlocked && fd.remote_admin_until
          ? h("button", {
              class: "danger",
              onclick: action(async () => {
                await api("POST", "homestead/front-door:unlockRemoteAdmin", { minutes: 0 });
                route();
              }),
            }, "Lock remote admin now")
          : null),
      fd.remote_admin_until
        ? h("div", { class: "banner warn", style: "margin-top: 10px" }, `Remote admin temporarily unlocked until ${when(fd.remote_admin_until)} (sensitive actions still require passkey confirmation).`)
        : null,
      policyOut));

    show(...parts);
    return;
  }

  // The choice.
  const pick = (provider) => { state.fdProvider = provider; route(); };
  if (!state.fdProvider) {
    const tsDetail = ts && ts.running && ts.origin
      ? `Ready on ${ts.origin} — 1-click HTTPS, no relay or domain needed.`
      : (ts && ts.detail) || "Private HTTPS for family on Tailscale, with no relay or domain.";
    parts.push(
      h("div", { class: "grid" },
        h("button", { class: "tile choice-card", onclick: () => pick("lan_https") },
          h("strong", {}, "Home Wi-Fi HTTPS (local only)"), h("span", {}, "Trusted HTTPS strictly on your local Wi-Fi—enables Face ID passkeys and installable PWAs on phones."),
          h("span", { class: "good" }, "100% of traffic stays inside your home network. Zero cloud relay.")),
        h("button", { class: "tile choice-card", onclick: () => pick("shared") },
          h("strong", {}, "Shared front door (easiest remote)"), h("span", {}, "Paste a single homestead-relay:// link from a friend or family member."),
          h("span", { class: "good" }, "No domain or cloud account needed. Still end-to-end encrypted.")),
        h("button", { class: "tile choice-card", onclick: () => pick("tailscale") },
          h("strong", {}, "Tailscale (no relay)"), h("span", {}, tsDetail),
          h("span", { class: "good" }, "Free private HTTPS with zero relay or domain purchase.")),
        h("button", { class: "tile choice-card", onclick: () => pick("digitalocean") },
          h("strong", {}, "Your own server"), h("span", {}, "On DigitalOcean. About $4 a month, including 500 GB of traffic."),
          h("span", { class: "good" }, "End-to-end encrypted with automatic certificate locking.")),
        h("button", { class: "tile choice-card", onclick: () => pick("cloudflare") },
          h("strong", {}, "Cloudflare Tunnel"), h("span", {}, "Free, with no server to look after."),
          h("span", { class: "warn-text" }, "Cloudflare can see everything that passes through, including photos."))),
      h("p", { class: "muted" }, "DigitalOcean and Cloudflare need a domain name you own, such as example.com."));
    show(...parts);
    return;
  }

  const provider = state.fdProvider;
  const defaultName = idFromName(state.homestead.display_name || "home").replace(/^the-/, "").replace(/-homestead$/, "").slice(0, 30);
  const name = h("input", { value: defaultName, required: true });
  const out = h("div");

  // Home Wi-Fi HTTPS (private LAN IP + wildcard HTTPS, zero relay traffic).
  if (provider === "lan_https") {
    let lanMode = state.lanHttpsMode || "cloudflare";
    const modeSelect = h("select", {
      onchange: (ev) => { state.lanHttpsMode = ev.target.value; route(); },
    },
      h("option", { value: "cloudflare", selected: lanMode === "cloudflare" }, "Cloudflare DNS-only (trusted Let's Encrypt cert, zero relay)"),
      h("option", { value: "dns_helper", selected: lanMode === "dns_helper" }, "LAN DNS helper (zero-domain wildcard DNS, Plex-style)"),
      h("option", { value: "self_signed", selected: lanMode === "self_signed" }, "Instant self-signed local CA (offline, no account)"));
    const portIn = h("input", { type: "number", value: String((lanHttps && lanHttps.port) || 8788), min: "1", max: "65535" });
    const cfTokenIn = h("input", { type: "password", autocomplete: "off", placeholder: "Cloudflare API token (Zone DNS Edit)" });
    const domainIn = h("input", { placeholder: "example.com", autocomplete: "off" });
    const cfCheckOut = h("div");
    const helperUrlIn = h("input", { placeholder: "https://lan-dns.homestead.app", autocomplete: "off" });

    const modeFields = lanMode === "cloudflare"
      ? [
          h("p", { class: "muted" }, "Points ", h("code", {}, `${defaultName}.your-domain`), " and ", h("code", {}, `*.apps.${defaultName}.your-domain`), " directly to your computer's private Wi-Fi IP (", h("code", {}, (lanHttps && lanHttps.lan_ip) || "local IP"), ") with Cloudflare proxying turned OFF, then gets a browser-trusted Let's Encrypt wildcard certificate over DNS-01."),
          label("Cloudflare API token (Zone DNS Edit)", cfTokenIn),
          h("div", { class: "row" }, h("button", {
            type: "button",
            onclick: action(async () => {
              cfCheckOut.replaceChildren(h("p", { class: "muted" }, "Checking token…"));
              const r = await api("POST", "homestead/front-door:checkToken", { provider: "cloudflare", api_token: cfTokenIn.value.trim() });
              if (r.domains && r.domains.length) {
                domainIn.value = r.domains[0];
                cfCheckOut.replaceChildren(h("p", { class: "check-done" }, `✓ Found domains: ${r.domains.join(", ")}`));
              } else {
                cfCheckOut.replaceChildren(h("p", { class: "muted" }, "Token accepted. Enter your domain below."));
              }
            }),
          }, "Check token & load domains")),
          cfCheckOut,
          label("Domain", domainIn),
        ]
      : lanMode === "dns_helper"
        ? [
            h("p", { class: "muted" }, "Connects to a lightweight LAN DNS helper that maps your private Wi-Fi IP to a wildcard domain and solves DNS-01 challenges while your private key stays strictly on this computer."),
            label("LAN DNS helper URL", helperUrlIn),
          ]
        : [
            h("p", { class: "muted" }, "Creates a local Homestead certificate authority right on this computer with zero external accounts. Download the Local CA certificate on phones to trust it cleanly."),
          ];

    parts.push(h("form", {
      class: "card",
      onsubmit: async (ev) => {
        ev.preventDefault();
        out.replaceChildren(h("p", { class: "muted" }, "Setting up Home Wi-Fi HTTPS…"));
        try {
          const payload = {
            mode: lanMode,
            name: name.value.trim(),
            port: Number(portIn.value) || 8788,
          };
          if (lanMode === "cloudflare") {
            payload.api_token = cfTokenIn.value.trim();
            payload.domain = domainIn.value.trim();
          } else if (lanMode === "dns_helper") {
            payload.helper_url = helperUrlIn.value.trim();
          }
          await api("POST", "homestead/lan-https:setUp", payload);
          state.homestead = await api("GET", "homestead");
          state.fdProvider = null;
          route();
        } catch (e) {
          out.replaceChildren(errorBox(e));
        }
      },
    },
      h("h2", { style: "margin-top: 0" }, "Turn on Home Wi-Fi HTTPS"),
      label("Certificate mode", modeSelect),
      label("Short name for your Homestead", name),
      ...modeFields,
      label("Local HTTPS port", portIn),
      h("div", { class: "row" },
        h("button", { type: "submit", class: "primary" }, "Turn on Home Wi-Fi HTTPS"),
        h("button", { type: "button", onclick: () => pick(null) }, "Back")),
      out));
    show(...parts);
    return;
  }

  // Tailscale: one-click HTTPS with no relay.
  if (provider === "tailscale") {
    const ready = ts && ts.running && ts.origin;
    parts.push(h("div", { class: "card" },
      h("h2", { style: "margin-top: 0" }, "Turn on Tailscale HTTPS"),
      ready
        ? h("p", {}, "Tailscale is running on this computer. Turning it on makes your Homestead reachable at ", h("strong", {}, ts.origin), " for anyone in your Tailscale network—no relay, no domain purchase.")
        : h("p", { class: "banner warn" }, (ts && ts.detail) || "Install and sign in to Tailscale on this computer first, then come back here."),
      h("p", { class: "muted" }, "Note: Tailscale gives your Homestead one private HTTPS address (great for the console, passkeys, and native phone apps). For isolated web app origins away from home, use a front door."),
      h("div", { class: "row" },
        ready ? h("button", {
          class: "primary",
          onclick: action(async () => {
            out.replaceChildren(h("p", { class: "muted" }, "Turning on Tailscale HTTPS…"));
            await api("POST", "homestead/tailscale:enable", {});
            state.homestead = await api("GET", "homestead");
            state.fdProvider = null;
            route();
          }),
        }, "Turn on Tailscale") : h("a", { class: "button primary", href: "https://tailscale.com/download", target: "_blank", rel: "noopener noreferrer" }, "Get Tailscale ↗"),
        h("button", { type: "button", onclick: () => pick(null) }, "Back")),
      out));
    show(...parts);
    return;
  }

  // Shared front door: single paste (or deep-link pre-fill) + name.
  if (provider === "shared") {
    const prefill = state.fdPrefillUri || "";
    state.fdPrefillUri = null;
    const uriIn = h("input", { value: prefill, placeholder: "homestead-relay://front.example:7835?fp=…", autocomplete: "off", required: true });
    const preview = h("strong", {});
    const updateSharedPreview = () => {
      const m = uriIn.value.trim().match(/^homestead-relay:\/\/([^:/?#]+)/i);
      const dm = uriIn.value.trim().match(/[?&]domain=([^&#]+)/i);
      const dom = dm ? decodeURIComponent(dm[1]) : (m ? m[1] : "front.example");
      preview.textContent = `https://${name.value.trim() || "name"}.${dom}`;
    };
    uriIn.addEventListener("input", updateSharedPreview);
    name.addEventListener("input", updateSharedPreview);
    updateSharedPreview();
    parts.push(h("form", {
      class: "card",
      onsubmit: async (ev) => {
        ev.preventDefault();
        out.replaceChildren();
        try {
          await api("POST", "homestead/front-door:setUp", {
            provider: "shared",
            connect_uri: uriIn.value.trim(),
            name: name.value.trim(),
          });
          state.fdProvider = null;
          location.hash = "#/front-door";
          route();
        } catch (e) {
          out.append(errorBox(e));
        }
      },
    },
      h("h2", {}, "Connect to a shared front door"),
      label("Front door link", uriIn, "Paste the homestead-relay://… link given to you by whoever runs the front door."),
      label("Your Homestead's name", name, "Lowercase letters, digits and hyphens."),
      h("p", {}, "Your Homestead will be at ", preview),
      h("div", { class: "row" }, h("button", { class: "primary", type: "submit" }, "Connect"), h("button", { type: "button", onclick: () => pick(null) }, "Back")),
      out));
    show(...parts);
    return;
  }

  // DigitalOcean or Cloudflare: token-first with preflight domain discovery.
  const domain = h("input", { placeholder: "example.com", autocomplete: "off", required: true });
  const domainSelect = h("select", { hidden: true });
  const preview = h("strong", {});
  const showPreview = () => { preview.textContent = `https://${name.value.trim() || "name"}.${domain.value.trim() || "example.com"}`; };
  domain.addEventListener("input", showPreview);
  name.addEventListener("input", showPreview);
  domainSelect.addEventListener("change", () => {
    if (domainSelect.value === "__other__") {
      domain.hidden = false;
      domain.value = "";
      domain.focus();
    } else {
      domain.value = domainSelect.value;
      domain.hidden = true;
    }
    showPreview();
  });
  showPreview();

  const populateDomains = (domains) => {
    if (!domains || !domains.length) return;
    domainSelect.replaceChildren(
      ...domains.map((d) => h("option", { value: d }, d)),
      h("option", { value: "__other__" }, "Enter another domain…"),
    );
    domainSelect.hidden = false;
    domain.value = domains[0];
    domain.hidden = true;
    showPreview();
  };

  const token = h("input", { type: "password", autocomplete: "off", required: true });
  const tokenCheckOut = h("div");
  const checkTokenBtn = h("button", {
    type: "button",
    onclick: action(async () => {
      tokenCheckOut.replaceChildren(h("p", { class: "muted" }, "Checking token…"));
      const r = await api("POST", "homestead/front-door:checkToken", { provider, api_token: token.value.trim() });
      populateDomains(r.domains);
      tokenCheckOut.replaceChildren(h("p", { class: "check-done" }, r.domains.length ? `✓ Token works — found ${r.domains.length} domain${r.domains.length === 1 ? "" : "s"} in your account.` : "✓ Token works. Type your domain below."));
    }),
  }, "Check token & find domains");

  const dns = h("select", {}, h("option", { value: "digitalocean" }, "DigitalOcean"), h("option", { value: "cloudflare" }, "Cloudflare (DNS only; it won't see your traffic)"));
  const cfToken = h("input", { type: "password", autocomplete: "off" });
  const cfCheckOut = h("div");
  const cfBox = h("div", { hidden: true },
    label("Cloudflare token", cfToken, h("span", {}, "Needs Zone → DNS → Edit. ", h("a", { href: "https://dash.cloudflare.com/profile/api-tokens", target: "_blank", rel: "noopener noreferrer" }, "Create Cloudflare token ↗"))),
    h("div", { class: "row" }, h("button", {
      type: "button",
      onclick: action(async () => {
        cfCheckOut.replaceChildren(h("p", { class: "muted" }, "Checking Cloudflare token…"));
        const r = await api("POST", "homestead/front-door:checkToken", { provider: "cloudflare", api_token: cfToken.value.trim() });
        populateDomains(r.domains);
        cfCheckOut.replaceChildren(h("p", { class: "check-done" }, r.domains.length ? `✓ Found ${r.domains.length} Cloudflare domain${r.domains.length === 1 ? "" : "s"}.` : "✓ Cloudflare token works."));
      }),
    }, "Check Cloudflare token")),
    cfCheckOut);
  dns.addEventListener("change", () => { cfBox.hidden = dns.value !== "cloudflare"; });

  const region = h("select", {}, ...REGIONS.map(([v, t]) => h("option", { value: v }, t)));
  const agree = h("input", { type: "checkbox", required: true });
  const tokenHelp = provider === "digitalocean"
    ? h("span", {}, "Needs permission to create/delete Droplets and DNS records. ", h("a", { href: "https://cloud.digitalocean.com/account/api/tokens", target: "_blank", rel: "noopener noreferrer" }, "Open DigitalOcean API Tokens ↗"))
    : h("span", {}, "Needs Zone → DNS → Edit and Account → Cloudflare Tunnel → Edit. ", h("a", { href: "https://dash.cloudflare.com/profile/api-tokens", target: "_blank", rel: "noopener noreferrer" }, "Open Cloudflare API Tokens ↗"));

  const fields = provider === "digitalocean"
    ? [
        label("DigitalOcean token", token, tokenHelp),
        h("div", { class: "row" }, checkTokenBtn),
        tokenCheckOut,
        label("Where your domain's DNS is", dns),
        cfBox,
        label("Your domain", h("div", {}, domainSelect, domain)),
        label("Your Homestead's name", name),
        h("p", {}, "Your Homestead will be at ", preview),
        label("Server location", region, "Pick the one nearest most of your family."),
        h("label", { class: "choice" }, agree, h("span", {}, "I understand this adds about $4 a month to my DigitalOcean bill.")),
      ]
    : [
        h("div", { class: "checklist-box" },
          h("strong", {}, "Create your Cloudflare API token in 3 steps"),
          h("ol", {},
            h("li", {}, "Open ", h("a", { href: "https://dash.cloudflare.com/profile/api-tokens", target: "_blank", rel: "noopener noreferrer" }, "Cloudflare API Tokens ↗"), " and click Create Token → Create Custom Token."),
            h("li", {}, "Add two permissions: Zone → DNS → Edit and Account → Cloudflare Tunnel → Edit."),
            h("li", {}, "Click Create Token, copy it, and paste it below."))),
        label("Cloudflare token", token, tokenHelp),
        h("div", { class: "row" }, checkTokenBtn),
        tokenCheckOut,
        label("Your domain", h("div", {}, domainSelect, domain), "It has to be in your Cloudflare account."),
        label("Your Homestead's name", name),
        h("p", {}, "Your Homestead will be at ", preview),
        h("label", { class: "choice" }, agree, h("span", {}, "I understand Cloudflare can see everything that passes through the front door.")),
      ];
  parts.push(h("form", {
    class: "card",
    onsubmit: async (ev) => {
      ev.preventDefault();
      out.replaceChildren();
      const body = { provider, api_token: token.value.trim(), domain: domain.value.trim(), name: name.value.trim() };
      if (provider === "digitalocean") {
        body.dns = dns.value;
        body.region = region.value;
        if (dns.value === "cloudflare") body.cloudflare_api_token = cfToken.value.trim();
      }
      try {
        await api("POST", "homestead/front-door:setUp", body);
        state.fdProvider = null;
        route();
      } catch (e) {
        out.append(errorBox(e));
      }
    },
  },
    h("h2", {}, provider === "digitalocean" ? "Your own server on DigitalOcean" : "Cloudflare Tunnel"),
    ...fields,
    h("div", { class: "row" }, h("button", { class: "primary", type: "submit" }, "Set it up"), h("button", { type: "button", onclick: () => pick(null) }, "Back")),
    out));
  show(...parts);
}

// ---------- agents, local harnesses & agent tasks ----------

function promptForAgentTask(task) {
  const id = task.id || "";
  const titleText = task.title || "this task";
  return `Please connect to my Homestead MCP server and call list_agent_tasks to inspect task ${id} ("${titleText}"). Claim it with claim_agent_task, review the schema and context, build or propose the right change in a sandbox, and finish by calling complete_agent_task linked to your proposal.`;
}

function taskKindLabel(kind) {
  return ({
    build_app: "Build app",
    change_app: "Change app",
    remix_app: "Remix app",
    mesh_schemas: "Connect apps",
    schema_migration: "Schema migration",
    custom: "Request",
  })[kind] || words(String(kind || "task"));
}

function harnessDisplayName(id) {
  return ({
    codex: "OpenAI Codex",
    gemini: "Google Gemini CLI",
    claude: "Claude",
  })[id] || words(String(id || "assistant"));
}

function runStatePillClass(st) {
  if (st === "succeeded") return "pill applied";
  if (st === "failed") return "pill failed";
  if (st === "cancelled") return "pill";
  return "pill open";
}

function runStateLabel(st) {
  return ({
    starting: "Starting…",
    running: "Running…",
    waiting: "Waiting for reply",
    succeeded: "Done",
    failed: "Failed",
    cancelled: "Cancelled",
  })[st] || words(String(st || "running"));
}

async function streamAgentRun(runId, { onEvent, signal }) {
  const res = await fetch(`/v1/agent-runs/${encodeURIComponent(runId)}/stream`, {
    method: "GET",
    credentials: "same-origin",
    headers: { "X-Homestead-Request": "1", Accept: "text/event-stream" },
    signal,
  });
  if (!res.ok || !res.body) {
    throw new Error(`Could not stream run (${res.status})`);
  }
  const reader = res.body.getReader();
  const dec = new TextDecoder();
  let buf = "";
  let curEvent = "message";
  let curData = [];
  const flush = () => {
    if (!curData.length) return;
    const raw = curData.join("\n");
    curData = [];
    let parsed = raw;
    try { parsed = JSON.parse(raw); } catch (_) { /* keep text */ }
    onEvent(curEvent, parsed);
    curEvent = "message";
  };
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    buf += dec.decode(value, { stream: true });
    let idx;
    while ((idx = buf.indexOf("\n")) >= 0) {
      const line = buf.slice(0, idx).replace(/\r$/, "");
      buf = buf.slice(idx + 1);
      if (line === "") {
        flush();
      } else if (line.startsWith("event:")) {
        curEvent = line.slice(6).trim() || "message";
      } else if (line.startsWith("data:")) {
        curData.push(line.slice(5).trimStart());
      }
    }
  }
  flush();
}

function renderRunCard(initialRun, { onFinished } = {}) {
  const run = {
    ...initialRun,
    proposals: Array.isArray(initialRun.proposals) ? [...initialRun.proposals] : [],
    preview_urls: Array.isArray(initialRun.preview_urls) ? [...initialRun.preview_urls] : [],
  };
  const pill = h("span", { class: runStatePillClass(run.state) }, runStateLabel(run.state));
  const cancelBtn = h("button", {
    type: "button",
    class: "danger",
    hidden: run.state === "succeeded" || run.state === "failed" || run.state === "cancelled",
    onclick: action(async () => {
      await api("POST", `agent-runs/${encodeURIComponent(run.id)}:cancel`, {});
    }),
  }, "Cancel");
  const toolsRow = h("div", { class: "run-tools" });
  const outputPre = h("pre", { class: "run-output", hidden: !run.output }, run.output || "");
  const errBox = h("p", { class: "error", style: "margin: 0", hidden: !run.error }, run.error || "");
  const linksRow = h("div", { class: "row", style: "margin-top: 0" });

  const renderLinks = () => {
    const kids = [];
    if (run.interactive) {
      kids.push(h("a", { class: "button primary", href: `#/studio/${encodeURIComponent(run.id)}` }, "Open in Studio"));
    }
    for (const p of run.proposals) {
      kids.push(h("a", { class: "button primary", href: `#/${p}` }, `Review ${p.replace("proposals/", "proposal ")}`));
    }
    for (const u of run.preview_urls) {
      kids.push(h("a", { class: "button", href: u, target: "_blank", rel: "noopener noreferrer" }, "Open sandbox preview"));
    }
    linksRow.replaceChildren(...kids);
    linksRow.hidden = kids.length === 0;
  };

  const addToolChip = (labelText, status) => {
    if (!labelText) return;
    const text = status ? `${labelText} (${status})` : labelText;
    toolsRow.append(h("span", { class: "pill" }, text));
    while (toolsRow.childNodes.length > 16) toolsRow.removeChild(toolsRow.firstChild);
  };

  for (const ev of (initialRun.events || [])) {
    if (ev.kind === "tool" && ev.tool) addToolChip(ev.tool, ev.status);
    else if (ev.kind === "permission" && ev.text) addToolChip(ev.text, "");
  }
  renderLinks();

  const card = h("div", { class: "run-card" },
    h("div", { class: "run-head" },
      h("div", {},
        h("strong", {}, harnessDisplayName(run.harness)),
        " ",
        pill,
        run.task_id ? h("span", { class: "muted", style: "margin-left: 8px; font-size: 12px" }, `task ${run.task_id}`) : null),
      cancelBtn),
    toolsRow,
    outputPre,
    errBox,
    linksRow);

  const isTerminal = (st) => st === "succeeded" || st === "failed" || st === "cancelled";
  if (!isTerminal(run.state)) {
    const ac = new AbortController();
    let seenSeq = (initialRun.events || []).reduce((m, e) => Math.max(m, e.seq || 0), 0);
    streamAgentRun(run.id, {
      signal: ac.signal,
      onEvent: (evKind, data) => {
        if (data && typeof data === "object" && typeof data.seq === "number") {
          if (data.seq <= seenSeq) return;
          seenSeq = data.seq;
        }
        if (evKind === "delta" && data?.text) {
          run.output = (run.output || "") + data.text;
          outputPre.hidden = false;
          outputPre.textContent = run.output;
          outputPre.scrollTop = outputPre.scrollHeight;
        } else if (evKind === "tool" && data?.tool) {
          addToolChip(data.tool, data.status);
        } else if (evKind === "permission" && data?.text) {
          addToolChip(data.text, "");
        } else if (evKind === "status" && data?.status) {
          run.state = data.status;
          pill.className = runStatePillClass(run.state);
          pill.textContent = runStateLabel(run.state);
        } else if (evKind === "done" || evKind === "error" || evKind === "snapshot") {
          const nextState = data?.detail?.state || data?.state || data?.status || (evKind === "error" ? "failed" : "succeeded");
          run.state = nextState;
          pill.className = runStatePillClass(run.state);
          pill.textContent = runStateLabel(run.state);
          cancelBtn.hidden = true;
          const errText = data?.detail?.error || data?.error || (evKind === "error" ? data?.text : null);
          if (errText) {
            errBox.hidden = false;
            errBox.textContent = errText;
          }
          const props = data?.detail?.proposals || data?.proposals || [];
          const prevs = data?.detail?.preview_urls || data?.preview_urls || [];
          for (const p of props) if (!run.proposals.includes(p)) run.proposals.push(p);
          for (const u of prevs) if (!run.preview_urls.includes(u)) run.preview_urls.push(u);
          renderLinks();
          // Fetch final run snapshot so any proposals/preview links extracted server-side appear immediately.
          api("GET", `agent-runs/${encodeURIComponent(run.id)}`).then((finalRun) => {
            if (!finalRun) return;
            for (const p of (finalRun.proposals || [])) if (!run.proposals.includes(p)) run.proposals.push(p);
            for (const u of (finalRun.preview_urls || [])) if (!run.preview_urls.includes(u)) run.preview_urls.push(u);
            if (finalRun.output && finalRun.output.length > (run.output || "").length) {
              run.output = finalRun.output;
              outputPre.hidden = false;
              outputPre.textContent = run.output;
            }
            renderLinks();
            if (onFinished) onFinished(finalRun);
          }).catch(() => {
            if (onFinished) onFinished(run);
          });
        }
      },
    }).catch(() => {
      /* stream closed or aborted */
    });
  }

  return card;
}

function studioMilestoneForTool(toolName) {
  const t = String(toolName || "").toLowerCase();
  if (t.includes("describe_homestead") || t.includes("list_schemas")) return { key: "schemas", label: "Checked schemas" };
  if (t.includes("get_app_files") || t.includes("get_registry_app_files") || t.includes("get_example")) return { key: "source", label: "Read app code" };
  if (t.includes("create_sandbox")) return { key: "sandbox", label: "Created sandbox" };
  if (t.includes("sandbox_install") || t.includes("sandbox_patch_files")) return { key: "install", label: "Updated sandbox" };
  if (t.includes("sandbox_preview") || t.includes("sandbox_call")) return { key: "verify", label: "Tested in sandbox" };
  if (t.includes("validate_app")) return { key: "validate", label: "Checked with steward" };
  if (t.includes("propose_app") || t.includes("propose_binding")) return { key: "propose", label: "Submitted proposal" };
  return null;
}

async function studioView(runId, queryStr) {
  const params = new URLSearchParams(queryStr || "");
  const isAdmin = state.me?.role === "admin";
  const [appsRes, regRes, harnessInfo, runsRes] = await Promise.all([
    api("GET", "apps").catch(() => ({ results: [] })),
    isAdmin ? api("GET", "registry").catch(() => ({ apps: [] })) : Promise.resolve({ apps: [] }),
    isAdmin ? api("GET", "homestead/agent-harnesses").catch(() => ({ via_front_door: false, harnesses: [] })) : Promise.resolve({ via_front_door: false, harnesses: [] }),
    isAdmin ? api("GET", "agent-runs").catch(() => ({ agent_runs: [] })) : Promise.resolve({ agent_runs: [] }),
  ]);
  const installedApps = (appsRes.results || []).filter((a) => a.version);
  const registryApps = (regRes.apps || []).filter((a) => a.kind !== "native");
  const runnableHarnesses = (harnessInfo.harnesses || []).filter((x) => x.runnable && (x.id === "codex" || x.id === "gemini"));
  const recentRuns = Array.isArray(runsRes.agent_runs) ? runsRes.agent_runs : (runsRes.results || []);

  let activeRun = null;
  if (runId) {
    activeRun = await api("GET", `agent-runs/${encodeURIComponent(runId)}`).catch(() => null);
  }

  // --- Mode 1: Active interactive (or completed) Studio session ---
  if (activeRun) {
    const run = {
      ...activeRun,
      messages: Array.isArray(activeRun.messages) ? [...activeRun.messages] : [],
      proposals: Array.isArray(activeRun.proposals) ? [...activeRun.proposals] : [],
      preview_urls: Array.isArray(activeRun.preview_urls) ? [...activeRun.preview_urls] : [],
    };
    const statePill = h("span", { class: runStatePillClass(run.state) }, runStateLabel(run.state));
    const milestonesRow = h("div", { class: "studio-milestones" });
    const milestones = new Map();
    const renderMilestones = () => {
      milestonesRow.replaceChildren(
        ...Array.from(milestones.values()).map((m) =>
          h("span", { class: `studio-milestone ${m.done ? "done" : ""}` }, m.done ? `✓ ${m.label}` : `${m.label}…`)),
      );
    };
    const markTool = (toolName, status) => {
      const m = studioMilestoneForTool(toolName);
      if (!m) return;
      const done = status === "completed" || status === "allowed";
      const prev = milestones.get(m.key);
      milestones.set(m.key, { label: m.label, done: done || Boolean(prev?.done) });
      renderMilestones();
    };

    const threadEl = h("div", { class: "studio-thread" });
    let liveAssistantEl = null;
    let liveAssistantText = "";

    const renderMessages = () => {
      threadEl.replaceChildren(
        ...run.messages.map((m) => h("div", { class: `studio-msg ${m.role === "user" ? "user" : "assistant"}` }, m.text)),
      );
      if (liveAssistantText) {
        liveAssistantEl = h("div", { class: "studio-msg assistant" }, liveAssistantText);
        threadEl.append(liveAssistantEl);
      } else {
        liveAssistantEl = null;
      }
      threadEl.scrollTop = threadEl.scrollHeight;
    };

    const errBox = h("p", { class: "error", style: "margin: 0", hidden: !run.error }, run.error || "");
    const proposalLinks = h("div", { class: "row", style: "margin-top: 0" });
    const renderProposals = () => {
      proposalLinks.replaceChildren(
        ...run.proposals.map((p) =>
          h("a", { class: "button primary", href: `#/${p}` }, `Review & Approve (${p.replace("proposals/", "")})`)),
      );
      proposalLinks.hidden = run.proposals.length === 0;
    };

    // Right pane: Live Sandbox Preview + Role Switcher
    let currentPreviewUrl = run.preview_urls[run.preview_urls.length - 1] || "";
    let currentRole = "people/sandbox-admin";
    const previewIframe = h("iframe", {
      class: "studio-iframe",
      title: "Live sandbox preview",
      hidden: !currentPreviewUrl,
    });
    if (currentPreviewUrl) previewIframe.src = currentPreviewUrl;
    const previewPlaceholder = h("div", {
      class: "muted",
      style: "padding: 48px 16px; text-align: center; border: 1px dashed var(--line); border-radius: 10px",
      hidden: Boolean(currentPreviewUrl),
    }, "Your live sandbox preview will appear here as soon as the assistant installs the first draft.");
    const openTabLink = h("a", {
      class: "button",
      href: currentPreviewUrl || "#",
      target: "_blank",
      rel: "noopener noreferrer",
      hidden: !currentPreviewUrl,
    }, "Open tab");
    const previewStatus = h("span", { class: "muted", style: "font-size: 12px" }, "");

    const setPreviewUrl = (url, forceReload = false) => {
      if (!url) return;
      const same = url === currentPreviewUrl;
      currentPreviewUrl = url;
      previewPlaceholder.hidden = true;
      previewIframe.hidden = false;
      openTabLink.hidden = false;
      openTabLink.href = url;
      if (!same || forceReload) {
        previewIframe.src = "about:blank";
        setTimeout(() => { previewIframe.src = url; }, 30);
      }
    };

    const roles = [
      { id: "people/sandbox-admin", label: "Admin" },
      { id: "people/sam", label: "Member" },
      { id: "people/june", label: "Guest" },
    ];
    const roleBtns = roles.map((r) => {
      const btn = h("button", {
        type: "button",
        class: r.id === currentRole ? "active" : "",
        onclick: action(async () => {
          if (!run.sandbox_id || !run.preview_app_id) return;
          currentRole = r.id;
          for (const b of roleBtns) b.classList.toggle("active", b === btn);
          previewStatus.textContent = `Switching to ${r.label}…`;
          const res = await api("POST", `sandboxes/${encodeURIComponent(run.sandbox_id)}:previewUrl`, {
            app: run.preview_app_id,
            as: r.id,
          });
          previewStatus.textContent = `Viewing as ${r.label}`;
          setPreviewUrl(res.url, true);
        }),
      }, r.label);
      return btn;
    });
    const roleGroup = h("div", { class: "studio-role-group", hidden: !(run.sandbox_id && run.preview_app_id) }, ...roleBtns);

    const refreshPreview = async () => {
      if (run.sandbox_id && run.preview_app_id) {
        const res = await api("POST", `sandboxes/${encodeURIComponent(run.sandbox_id)}:previewUrl`, {
          app: run.preview_app_id,
          as: currentRole,
        }).catch(() => null);
        if (res?.url) {
          setPreviewUrl(res.url, true);
          return;
        }
      }
      if (currentPreviewUrl) setPreviewUrl(currentPreviewUrl, true);
    };

    // Reply composer (shown for interactive sessions)
    const replyIn = h("textarea", {
      placeholder: 'Ask for a tweak, e.g. "Make overdue items red" or "Add a filter by person"…',
      style: "min-height: 64px; font-family: inherit",
    });
    const sendReply = async (text) => {
      const prompt = text.trim();
      if (!prompt) return;
      replyIn.value = "";
      await api("POST", `agent-runs/${encodeURIComponent(run.id)}:reply`, { prompt });
    };
    const sendBtn = h("button", {
      type: "button",
      class: "primary",
      onclick: action(() => sendReply(replyIn.value)),
    }, "Send follow-up");
    const shipBtn = h("button", {
      type: "button",
      onclick: action(() => sendReply("Looks great! Please run validate_app, fix any steward warnings, and submit the final proposal with propose_app (passing sandbox_preview_url).")),
    }, "Ship it (Propose)");
    const closeBtn = h("button", {
      type: "button",
      onclick: action(async () => {
        await api("POST", `agent-runs/${encodeURIComponent(run.id)}:close`, {});
      }),
    }, "Finish session");
    const cancelBtn = h("button", {
      type: "button",
      class: "danger",
      onclick: action(async () => {
        await api("POST", `agent-runs/${encodeURIComponent(run.id)}:cancel`, {});
      }),
    }, "Cancel");

    const composerBox = h("div", { style: "display: flex; flex-direction: column; gap: 8px" },
      replyIn,
      h("div", { class: "row", style: "margin-top: 0" }, sendBtn, shipBtn, closeBtn, cancelBtn));

    const syncControls = () => {
      const isTerminal = run.state === "succeeded" || run.state === "failed" || run.state === "cancelled";
      statePill.className = runStatePillClass(run.state);
      statePill.textContent = runStateLabel(run.state);
      roleGroup.hidden = !(run.sandbox_id && run.preview_app_id);
      composerBox.hidden = !run.interactive || isTerminal;
      sendBtn.disabled = run.state !== "waiting";
      shipBtn.disabled = run.state !== "waiting";
      replyIn.disabled = run.state !== "waiting";
      closeBtn.hidden = isTerminal || !run.interactive;
      cancelBtn.hidden = isTerminal;
    };

    for (const ev of (activeRun.events || [])) {
      if (ev.kind === "tool" && ev.tool) markTool(ev.tool, ev.status);
    }
    renderMessages();
    renderProposals();
    syncControls();

    const isTerminal = (st) => st === "succeeded" || st === "failed" || st === "cancelled";
    if (!isTerminal(run.state)) {
      const ac = new AbortController();
      const onHash = () => {
        if (!location.hash.startsWith(`#/studio/${run.id}`)) {
          ac.abort();
          window.removeEventListener("hashchange", onHash);
        }
      };
      window.addEventListener("hashchange", onHash);
      let seenSeq = (activeRun.events || []).reduce((m, e) => Math.max(m, e.seq || 0), 0);
      streamAgentRun(run.id, {
        signal: ac.signal,
        onEvent: (evKind, data) => {
          if (data && typeof data === "object" && typeof data.seq === "number") {
            if (data.seq <= seenSeq) return;
            seenSeq = data.seq;
          }
          if (evKind === "user_message" && data?.text) {
            run.messages.push({ role: "user", text: data.text });
            liveAssistantText = "";
            renderMessages();
          } else if (evKind === "delta" && data?.text) {
            liveAssistantText += data.text;
            if (!liveAssistantEl) {
              liveAssistantEl = h("div", { class: "studio-msg assistant" }, liveAssistantText);
              threadEl.append(liveAssistantEl);
            } else {
              liveAssistantEl.textContent = liveAssistantText;
            }
            threadEl.scrollTop = threadEl.scrollHeight;
          } else if (evKind === "tool" && data?.tool) {
            markTool(data.tool, data.status);
            const t = String(data.tool).toLowerCase();
            if (data.status === "completed" && (t.includes("sandbox_install") || t.includes("sandbox_patch_files"))) {
              api("GET", `agent-runs/${encodeURIComponent(run.id)}`).then((snap) => {
                if (!snap) return;
                run.sandbox_id = snap.sandbox_id || run.sandbox_id;
                run.preview_app_id = snap.preview_app_id || run.preview_app_id;
                const latest = (snap.preview_urls || []).slice(-1)[0];
                if (latest) {
                  if (!run.preview_urls.includes(latest)) run.preview_urls.push(latest);
                  setPreviewUrl(latest, true);
                } else {
                  refreshPreview();
                }
                syncControls();
              }).catch(() => {});
            }
          } else if (evKind === "status" && data?.status) {
            run.state = data.status;
            syncControls();
          } else if (evKind === "turn_done" || evKind === "done" || evKind === "error" || evKind === "snapshot") {
            if (liveAssistantText) {
              run.messages.push({ role: "assistant", text: liveAssistantText });
              liveAssistantText = "";
              renderMessages();
            }
            const nextState = data?.detail?.state || data?.state || data?.status || (evKind === "error" ? "failed" : evKind === "turn_done" ? "waiting" : "succeeded");
            run.state = nextState;
            const errText = data?.detail?.error || data?.error || (evKind === "error" ? data?.text : null);
            if (errText) {
              errBox.hidden = false;
              errBox.textContent = errText;
            }
            const detail = data?.detail || data || {};
            if (detail.sandbox_id) run.sandbox_id = detail.sandbox_id;
            if (detail.preview_app_id) run.preview_app_id = detail.preview_app_id;
            for (const p of (detail.proposals || [])) if (!run.proposals.includes(p)) run.proposals.push(p);
            for (const u of (detail.preview_urls || [])) if (!run.preview_urls.includes(u)) run.preview_urls.push(u);
            if (run.preview_urls.length) {
              setPreviewUrl(run.preview_urls[run.preview_urls.length - 1], evKind === "turn_done");
            }
            renderProposals();
            syncControls();
            if (evKind !== "turn_done") {
              refreshBadges();
            }
          }
        },
      }).catch(() => {});
    }

    show(
      h("div", { class: "row", style: "justify-content: space-between; align-items: center; margin-top: 0" },
        h("div", {},
          h("p", { style: "margin: 0 0 4px" }, h("a", { href: "#/studio" }, "← New Studio session")),
          h("h1", { style: "margin: 0" },
            "App Studio",
            run.app_id ? ` · ${run.app_id}` : "",
            " ",
            statePill)),
        h("span", { class: "muted" }, harnessDisplayName(run.harness))),
      h("div", { class: "studio-layout" },
        h("div", { class: "studio-pane" },
          milestonesRow,
          threadEl,
          errBox,
          proposalLinks,
          composerBox),
        h("div", { class: "studio-pane" },
          h("div", { class: "studio-preview-bar" },
            h("strong", {}, "Live sandbox preview"),
            h("div", { class: "row", style: "margin-top: 0; align-items: center" },
              roleGroup,
              h("button", { type: "button", onclick: action(refreshPreview) }, "Reload"),
              openTabLink)),
          previewStatus,
          previewPlaceholder,
          previewIframe)),
    );
    return;
  }

  // --- Mode 2: Launcher (Build new / Change app / Remix app / Connect apps) ---
  let mode = params.get("mode") || "build";
  if (!["build", "change", "remix", "mesh"].includes(mode)) mode = "build";
  const preApp = params.get("app") || "";
  const preSource = params.get("source") || (installedApps.some((a) => a.id === preApp) ? "installed" : "registry");
  const prePath = params.get("path") || "";
  const prePrompt = params.get("prompt") || "";

  const modeMeta = [
    { id: "build", label: "Build a new app", placeholder: 'e.g. "A family recipe book with tags, prep time, and a weekly meal plan view"' },
    { id: "change", label: "Change an existing app", placeholder: 'e.g. "Add a filter by person and highlight overdue items in red"' },
    { id: "remix", label: "Remix an app", placeholder: 'e.g. "Turn this grocery list into a camping packing checklist with gear categories"' },
    { id: "mesh", label: "Connect two apps", placeholder: 'e.g. "When I add a meal to Meal Planner, automatically add its ingredients to Grocery List"' },
  ];

  const promptIn = h("textarea", {
    style: "min-height: 110px; font-family: inherit",
    value: prePrompt || (prePath ? `On page ${prePath}: ` : ""),
  });
  const appSel = h("select");
  const remixDataSel = h("select", {},
    h("option", { value: "new_app" }, "Start fresh as a new app (fork with a new id)"),
    h("option", { value: "keep_data" }, "Keep my existing data (share or bind to the existing collection)"));
  const harnessSel = h("select", {},
    ...runnableHarnesses.map((hr) => h("option", { value: hr.id }, harnessDisplayName(hr.id))));

  const appPickerWrap = h("div");
  const remixModeWrap = h("div", {}, label("How should the remix handle data?", remixDataSel));
  const chipsWrap = h("div", { class: "studio-chips" });
  const formOut = h("div");

  const populateAppOptions = () => {
    appSel.replaceChildren();
    if (mode === "change") {
      for (const a of installedApps) {
        appSel.append(h("option", { value: `installed:${a.id}`, selected: a.id === preApp }, `${a.display_name} (${a.id} v${a.version})`));
      }
      if (!installedApps.length) appSel.append(h("option", { value: "" }, "No installed apps yet"));
    } else if (mode === "remix") {
      if (installedApps.length) {
        const g1 = h("optgroup", { label: "Installed on your Homestead" });
        for (const a of installedApps) {
          g1.append(h("option", { value: `installed:${a.id}`, selected: preSource === "installed" && a.id === preApp }, `${a.display_name} (${a.id})`));
        }
        appSel.append(g1);
      }
      if (registryApps.length) {
        const g2 = h("optgroup", { label: "App Registry" });
        for (const r of registryApps) {
          g2.append(h("option", { value: `registry:${r.id}`, selected: preSource === "registry" && r.id === preApp }, `${r.display_name} (${r.id})`));
        }
        appSel.append(g2);
      }
    }
  };

  const chipsByMode = {
    build: [
      "Track household chores with weekly rotation",
      "Family recipe box with tags & servings",
      "Reading list with ratings and notes",
      "Use Homestead AI to summarize notes",
    ],
    change: [
      "Add search and category filter",
      "Make the layout cleaner on mobile phones",
      "Add an export or print-friendly view",
      "Fix a layout or data bug",
    ],
    remix: [
      "Turn Grocery List into a Camping Packing List",
      "Customize fields and categories for our family",
      "Add a shared guest view for relatives",
    ],
    mesh: [
      "Connect two apps that track similar items",
      "Auto-create records in one app when another changes",
    ],
  };

  const modeBtns = modeMeta.map((m) =>
    h("button", {
      type: "button",
      class: `studio-mode-btn ${m.id === mode ? "active" : ""}`,
      onclick: () => {
        mode = m.id;
        syncModeUI();
      },
    }, m.label));

  const syncModeUI = () => {
    modeBtns.forEach((b, i) => b.classList.toggle("active", modeMeta[i].id === mode));
    const meta = modeMeta.find((m) => m.id === mode);
    promptIn.placeholder = meta?.placeholder || "";
    populateAppOptions();
    appPickerWrap.replaceChildren(
      mode === "change"
        ? label("Which installed app?", appSel)
        : mode === "remix"
          ? label("Which app do you want to remix?", appSel)
          : null,
    );
    remixModeWrap.hidden = mode !== "remix";
    chipsWrap.replaceChildren(
      ...(chipsByMode[mode] || []).map((text) =>
        h("button", {
          type: "button",
          class: "studio-chip",
          onclick: () => {
            promptIn.value = text;
            promptIn.focus();
          },
        }, text)),
    );
  };
  syncModeUI();

  const buildComposedPrompt = () => {
    const idea = promptIn.value.trim();
    if (!idea) throw new Error("Describe what you want first.");
    const selVal = appSel.value || "";
    const [srcKind, appId] = selVal.includes(":") ? selVal.split(":", 2) : ["installed", selVal];
    if (mode === "change") {
      if (!appId) throw new Error("Choose an installed app to change.");
      return {
        mode: "change",
        appId,
        taskKind: "change_app",
        title: `Change ${appId}: ${idea.slice(0, 120)}`,
        context: { app_id: appId, ...(prePath ? { path: prePath } : {}) },
        prompt: `Change the installed app "${appId}": ${idea}`,
      };
    }
    if (mode === "remix") {
      if (!appId) throw new Error("Choose an app to remix.");
      const rMode = remixDataSel.value;
      const srcNote = srcKind === "registry"
        ? `Fetch it from the App Registry using get_registry_app_files("${appId}").`
        : `Read its current files using get_app_files("${appId}").`;
      const dataNote = rMode === "keep_data"
        ? "Keep our existing data accessible by reusing or binding to the existing collection."
        : "Fork this as a separate new app with a fresh lowercase id and set manifest.remixed_from.";
      return {
        mode: "remix",
        appId,
        taskKind: "remix_app",
        title: `Remix ${appId}: ${idea.slice(0, 120)}`,
        context: { source_app: appId, source: srcKind, remix_mode: rMode },
        prompt: `Remix the app "${appId}": ${idea}\n\n${srcNote} ${dataNote}`,
      };
    }
    if (mode === "mesh") {
      return {
        mode: "mesh",
        appId: null,
        taskKind: "mesh_schemas",
        title: idea.slice(0, 140),
        context: {},
        prompt: `Connect apps on our Homestead: ${idea}`,
      };
    }
    return {
      mode: "build",
      appId: null,
      taskKind: "build_app",
      title: idea.slice(0, 140),
      context: {},
      prompt: `Build a new Homestead app: ${idea}`,
    };
  };

  show(
    h("h1", {}, "App Studio"),
    h("p", { class: "muted" }, "Build new apps, customize installed ones, or remix community apps in a live sandbox before installing."),
    h("div", { class: "card" },
      h("div", { class: "studio-modes" }, ...modeBtns),
      appPickerWrap,
      remixModeWrap,
      label("What would you like to do?", promptIn),
      chipsWrap,
      runnableHarnesses.length > 1 ? label("Local AI assistant", harnessSel) : null,
      h("div", { class: "row" },
        runnableHarnesses.length
          ? h("button", {
              type: "button",
              class: "primary",
              onclick: action(async () => {
                const spec = buildComposedPrompt();
                const harness = runnableHarnesses.length > 1 ? harnessSel.value : runnableHarnesses[0].id;
                const started = await api("POST", "agent-runs", {
                  harness,
                  prompt: spec.prompt,
                  interactive: true,
                  mode: spec.mode,
                  app_id: spec.appId || undefined,
                });
                location.hash = `#/studio/${encodeURIComponent(started.id)}`;
              }),
            }, `Open live session (${runnableHarnesses.length > 1 ? "selected assistant" : harnessDisplayName(runnableHarnesses[0].id)})`)
          : null,
        h("button", {
          type: "button",
          class: runnableHarnesses.length ? "" : "primary",
          onclick: action(async () => {
            const spec = buildComposedPrompt();
            const created = await api("POST", "agent-tasks", {
              kind: spec.taskKind,
              title: spec.title,
              detail: spec.prompt,
              context: spec.context,
            });
            const copyText = promptForAgentTask(created);
            formOut.replaceChildren(
              h("div", { class: "banner", style: "margin-top: 10px" },
                h("span", {}, `Queued "${created.title}" for your assistant.`),
                h("button", { type: "button", class: "primary", onclick: (e) => copy(copyText, e.currentTarget) }, "Copy prompt (Claude / MCP)")),
            );
          }),
        }, runnableHarnesses.length ? "Queue for Claude / MCP instead" : "Queue & copy prompt (Claude / MCP)")),
      !runnableHarnesses.length && isAdmin
        ? h("p", { class: "muted", style: "font-size: 13px; margin-bottom: 0" },
            harnessInfo.via_front_door
              ? "Live local sessions run on your home network or this computer. You can queue a request above and run it via Claude / MCP remotely."
              : "Install Codex CLI (`codex`) or Gemini CLI (`gemini`) on this computer for live interactive sessions right here, or connect Claude over MCP in Settings.")
        : null,
      formOut),
    recentRuns.length
      ? [
          h("h2", {}, "Recent Studio sessions"),
          h("div", { class: "table" },
            h("table", {},
              h("tbody", {},
                ...recentRuns.slice(0, 8).map((r) => h("tr", {},
                  h("td", {}, h("a", { href: `#/studio/${encodeURIComponent(r.id)}` }, r.messages?.[0]?.text?.slice(0, 80) || r.id)),
                  h("td", {}, h("span", { class: runStatePillClass(r.state) }, runStateLabel(r.state))),
                  h("td", { class: "muted" }, `${harnessDisplayName(r.harness)} · ${when(r.create_time)}`)))))),
        ]
      : null,
  );
}

async function agentTasksSection({ allowList = true } = {}) {
  const kindSel = h("select", {},
    h("option", { value: "build_app" }, "Build a new app"),
    h("option", { value: "change_app" }, "Change an existing app"),
    h("option", { value: "remix_app" }, "Remix an app"),
    h("option", { value: "mesh_schemas" }, "Connect two apps together"),
    h("option", { value: "custom" }, "Something else"));
  const titleIn = h("input", {
    placeholder: 'e.g. "Build a family recipe book" or "Connect MealPlanner to GroceryGo"',
  });
  const detailIn = h("textarea", {
    placeholder: "Optional details (what fields, pages, or connections you want)…",
    style: "min-height: 76px; font-family: inherit",
  });
  const formOut = h("div");
  const listWrap = h("div");
  const runsWrap = h("div");

  const isAdmin = state.me?.role === "admin";
  let harnessInfo = { via_front_door: false, harnesses: [] };
  if (allowList && isAdmin) {
    harnessInfo = await api("GET", "homestead/agent-harnesses").catch(() => ({ via_front_door: false, harnesses: [] }));
  }
  const runnableHarnesses = (harnessInfo.harnesses || []).filter((x) => x.runnable && (x.id === "codex" || x.id === "gemini"));

  const loadRuns = async () => {
    if (!allowList || !isAdmin) return;
    const res = await api("GET", "agent-runs").catch(() => ({ agent_runs: [] }));
    const runs = Array.isArray(res.agent_runs) ? res.agent_runs : (res.results || []);
    if (!runs.length) {
      runsWrap.replaceChildren();
      return;
    }
    runsWrap.replaceChildren(
      h("p", { class: "muted", style: "margin: 14px 0 4px" }, "Local assistant runs"),
      ...runs.slice(0, 5).map((r) => renderRunCard(r, { onFinished: () => { loadList(); } })),
    );
  };

  const launchTaskRun = async (task, harnessId) => {
    const started = await api("POST", `agent-tasks/${encodeURIComponent(task.id)}:run`, { harness: harnessId });
    const card = renderRunCard(started, {
      onFinished: () => {
        loadList();
      },
    });
    if (!runsWrap.firstChild) {
      runsWrap.replaceChildren(
        h("p", { class: "muted", style: "margin: 14px 0 4px" }, "Local assistant runs"),
        card,
      );
    } else {
      runsWrap.insertBefore(card, runsWrap.children[1] || null);
    }
  };

  const loadList = async () => {
    if (!allowList) return;
    const res = await api("GET", "agent-tasks").catch(() => ({ agent_tasks: [] }));
    const all = Array.isArray(res.agent_tasks) ? res.agent_tasks : (res.results || []);
    const active = all.filter((t) => t.state === "open" || t.state === "claimed");
    if (!active.length) {
      listWrap.replaceChildren(
        h("p", { class: "muted", style: "margin-bottom: 0" }, "No open tasks right now. Add a request above and hand it off to your AI assistant."),
      );
      return;
    }
    listWrap.replaceChildren(
      ...active.map((t) => h("div", { class: "task-row" },
        h("div", { class: "task-body" },
          h("div", {},
            h("span", { class: `pill ${t.kind === "schema_migration" ? "failed" : "open"}` }, taskKindLabel(t.kind)),
            " ",
            h("strong", {}, t.title)),
          t.detail ? h("p", { class: "muted", style: "margin: 4px 0 0; white-space: pre-wrap" }, t.detail) : null,
          h("div", { class: "task-meta" },
            h("span", { class: "pill" }, t.state === "claimed" ? `In progress (${t.claimed_by || "assistant"})` : "Waiting"),
            h("span", {}, `Asked by ${String(t.created_by || "").replace("people/", "")}`),
            t.create_time ? h("span", {}, when(t.create_time)) : null)),
        h("div", { class: "row", style: "margin-top: 0" },
          ...runnableHarnesses.map((hr) => h("button", {
            type: "button",
            class: "primary",
            onclick: action(async () => {
              await launchTaskRun(t, hr.id);
            }),
          }, `Run with ${hr.id === "codex" ? "Codex" : "Gemini CLI"}`)),
          h("button", {
            type: "button",
            class: runnableHarnesses.length ? "" : "primary",
            onclick: (e) => copy(promptForAgentTask(t), e.currentTarget),
          }, "Copy prompt (Claude / MCP)"),
          isAdmin
            ? h("button", {
                type: "button",
                class: "danger",
                onclick: action(async () => {
                  await api("POST", `agent-tasks/${encodeURIComponent(t.id)}:dismiss`, {});
                  await loadList();
                }),
              }, "Dismiss")
            : null))),
    );
  };

  if (allowList) {
    await Promise.all([loadList(), loadRuns()]);
  }

  return h("div", { class: "card" },
    h("p", { class: "muted", style: "margin-top: 0" }, "Describe what you want in plain English, then run it with Codex or Gemini CLI on this computer, or copy the prompt into Claude, ChatGPT, Gemini, or Cursor."),
    harnessInfo.via_front_door && isAdmin
      ? h("p", { class: "muted", style: "font-size: 13px" }, "Local CLI runners are only available on your home network or this computer. Copy a prompt below to use your connected assistant remotely.")
      : null,
    label("What would you like help with?", kindSel),
    label("Request", titleIn),
    label("Extra details (optional)", detailIn),
    h("div", { class: "row" },
      h("button", {
        type: "button",
        class: "primary",
        onclick: action(async () => {
          const titleText = titleIn.value.trim();
          if (!titleText) throw new Error("Type a short request first.");
          const created = await api("POST", "agent-tasks", {
            kind: kindSel.value,
            title: titleText,
            detail: detailIn.value.trim(),
            context: {},
          });
          titleIn.value = "";
          detailIn.value = "";
          formOut.replaceChildren(
            h("div", { class: "banner", style: "margin-top: 10px" },
              h("span", {}, `Added "${created.title}" to your assistant's task queue.`),
              ...runnableHarnesses.map((hr) => h("button", {
                type: "button",
                class: "primary",
                onclick: action(async () => {
                  await launchTaskRun(created, hr.id);
                }),
              }, `Run with ${hr.id === "codex" ? "Codex" : "Gemini CLI"}`)),
              h("button", {
                type: "button",
                onclick: (e) => copy(promptForAgentTask(created), e.currentTarget),
              }, "Copy prompt (Claude / MCP)")),
          );
          if (allowList) await loadList();
        }),
      }, "Add task")),
    formOut,
    allowList ? h("div", { style: "margin-top: 14px" }, listWrap) : null,
    allowList ? runsWrap : null);
}

/// First-party MCP onboarding cards (Claude, OpenAI, Gemini, Cursor),
/// local CLI runner detection (Codex & Gemini CLI), and connected assistants list.
async function agentsCard() {
  const isAdmin = state.me?.role === "admin";
  const [list, harnessInfo] = await Promise.all([
    api("GET", "agent-connections").catch(() => ({ results: [] })),
    isAdmin
      ? api("GET", "homestead/agent-harnesses").catch(() => null)
      : Promise.resolve(null),
  ]);
  const mcpUrl = `${location.origin}/mcp`;
  const claudeCliCmd = `claude mcp add --transport http --scope user homestead ${mcpUrl}`;
  const codexCliCmd = `codex mcp add homestead --url ${mcpUrl}`;
  const geminiCliCmd = `gemini mcp add --transport http --scope user homestead ${mcpUrl}`;

  const rows = list.results.map((c) => h("tr", {},
    h("td", {}, c.client_name),
    h("td", { class: "muted" }, `by ${c.person.replace("people/", "")} · ${c.last_used_time ? `used ${when(c.last_used_time)}` : `connected ${when(c.create_time)}`}`),
    h("td", {}, c.kind === "app" ? ({ ready: "App · working", waiting: "App · waiting for you, under Apps", declined: "App · not allowed" })[c.access] : c.read_until && new Date(c.read_until) > new Date() ? `Can read ${c.read_scopes.map((s) => words(s.replace(":read", ""))).join(", ")} until ${when(c.read_until)}` : "Builds only"),
    h("td", {}, h("button", { class: "danger", onclick: action(async () => { await api("DELETE", c.path); route(); }) }, "Disconnect"))));

  const guideCard = (name, steps, copyLabel, copyValue) => h("div", { class: "assistant-card" },
    h("div", {},
      h("strong", {}, name),
      h("ol", {}, ...steps.map((step) => h("li", {}, step)))),
    h("div", { class: "row", style: "margin-top: 6px" },
      h("button", {
        type: "button",
        onclick: (e) => copy(copyValue, e.currentTarget),
      }, copyLabel)));

  let localRunnersBlock = null;
  if (harnessInfo && Array.isArray(harnessInfo.harnesses)) {
    const codexH = harnessInfo.harnesses.find((x) => x.id === "codex");
    const geminiH = harnessInfo.harnesses.find((x) => x.id === "gemini");
    const claudeH = harnessInfo.harnesses.find((x) => x.id === "claude");

    const codexPathIn = h("input", {
      value: codexH?.configured_path || "",
      placeholder: codexH?.binary_path || "Auto-detect `codex` on PATH",
      disabled: !!harnessInfo.via_front_door,
    });
    const geminiPathIn = h("input", {
      value: geminiH?.configured_path || "",
      placeholder: geminiH?.binary_path || "Auto-detect `gemini` on PATH",
      disabled: !!harnessInfo.via_front_door,
    });
    const pathMsg = h("div");

    const statusRow = (item) => {
      if (!item) return null;
      const badge = item.mode === "first_party_mcp_only"
        ? h("span", { class: "pill" }, "First-party MCP only")
        : item.runnable
          ? h("span", { class: "pill applied" }, item.version ? `Ready · ${item.version}` : "Ready")
          : item.installed && harnessInfo.via_front_door
            ? h("span", { class: "pill" }, "Installed (home network only)")
            : h("span", { class: "pill" }, "Not installed");
      return h("div", { class: "harness-row" },
        h("div", {},
          h("strong", {}, item.display_name),
          " ",
          badge,
          h("div", { class: "muted", style: "font-size: 13px; margin-top: 2px" },
            item.note || (item.binary_path ? `Detected at ${item.binary_path} (${item.protocol})` : item.install_hint || ""))),
      );
    };

    localRunnersBlock = h("div", { style: "margin: 14px 0" },
      h("p", { class: "muted", style: "margin-bottom: 6px" }, "Local CLI runners on this computer (optional)"),
      h("div", { class: "harness-list" },
        statusRow(codexH),
        statusRow(geminiH),
        statusRow(claudeH)),
      !harnessInfo.via_front_door
        ? h("details", {},
            h("summary", {}, "Custom Codex / Gemini CLI paths"),
            h("div", { class: "card", style: "margin-top: 8px" },
              h("p", { class: "muted", style: "margin-top: 0" }, "Leave blank to auto-detect on PATH. Each local run uses an empty scratch folder and a temporary build-only token revoked when the run finishes."),
              label("Codex CLI path (`codex`)", codexPathIn),
              label("Gemini CLI path (`gemini`)", geminiPathIn),
              h("div", { class: "row" },
                h("button", {
                  type: "button",
                  class: "primary",
                  onclick: action(async () => {
                    await api("PATCH", "homestead/agent-harnesses", {
                      codex_bin: codexPathIn.value.trim(),
                      gemini_bin: geminiPathIn.value.trim(),
                    });
                    pathMsg.replaceChildren(h("p", { class: "muted" }, "Saved. Refreshing status…"));
                    route();
                  }),
                }, "Save paths")),
              pathMsg))
        : null);
  }

  return h("div", { class: "card" },
    h("p", { style: "margin-top: 0" }, "Connect the AI assistant you already use — no developer API key required. Your assistant signs in to your Homestead over MCP, works in a practice copy, and suggests changes you approve under Proposals."),
    h("div", { class: "row", style: "margin-top: 0" },
      h("code", {}, mcpUrl),
      h("button", { type: "button", onclick: (e) => copy(mcpUrl, e.currentTarget) }, "Copy Homestead MCP address")),
    h("div", { class: "assistant-grid" },
      guideCard(
        "Claude (Desktop & claude.ai)",
        [
          "Open Settings → Connectors in Claude.",
          "Add a custom connector and paste your Homestead MCP address.",
          "Click Connect and sign in to your Homestead when prompted.",
        ],
        "Copy MCP address",
        mcpUrl,
      ),
      guideCard(
        "Claude Code (CLI)",
        [
          "Run the command below in your terminal (first-party Claude Code MCP).",
          "Start Claude Code and run /mcp to sign in to your Homestead.",
          "Ask it to check list_agent_tasks or build an app.",
        ],
        "Copy Claude Code command",
        claudeCliCmd,
      ),
      guideCard(
        "ChatGPT (OpenAI)",
        [
          "Open Settings → Connectors (or Apps) in ChatGPT.",
          "Add a new MCP server using your Homestead MCP address.",
          "Sign in to your Homestead when prompted to approve access.",
        ],
        "Copy MCP address",
        mcpUrl,
      ),
      guideCard(
        "Codex CLI (OpenAI)",
        [
          "Run the command below to connect Codex CLI over MCP.",
          "Sign in to your Homestead when prompted (or launch Codex locally from Agent Tasks).",
          "Ask it to check list_agent_tasks or propose an app.",
        ],
        "Copy Codex CLI command",
        codexCliCmd,
      ),
      guideCard(
        "Gemini (Connected Apps)",
        [
          "Open Connected Apps / MCP extensions in Gemini.",
          "Add a custom MCP server with your Homestead MCP address.",
          "Sign in to your Homestead to approve build-only access.",
        ],
        "Copy MCP address",
        mcpUrl,
      ),
      guideCard(
        "Gemini CLI (Google)",
        [
          "Run the command below to register Homestead in Gemini CLI.",
          "Sign in to your Homestead when prompted (or launch Gemini CLI locally from Agent Tasks).",
          "Ask it to check list_agent_tasks or build an app.",
        ],
        "Copy Gemini CLI command",
        geminiCliCmd,
      ),
      guideCard(
        "Cursor",
        [
          "Open Cursor Settings → MCP Servers.",
          "Add an HTTP server with your Homestead MCP address.",
          "Approve sign-in in your browser when Cursor connects.",
        ],
        "Copy MCP address",
        mcpUrl,
      ),
    ),
    localRunnersBlock,
    h("p", { class: "muted", style: "margin-bottom: 6px" }, "Connected assistants and apps"),
    rows.length ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...rows))) : h("p", { class: "muted" }, "No AI assistants connected yet."),
    h("details", { style: "margin-top: 10px" }, h("summary", {}, "For assistants that can't sign in: make a token"), agentCard()));
}

function agentCard() {
  const name = h("input", { value: "Claude Code", required: true });
  const out = h("div");
  return h("div", { class: "card" },
    h("p", { class: "muted" }, "It works in a practice copy with made-up data and can only suggest installs; you approve them under Proposals."),
    label("Agent name", name),
    h("div", { class: "row" }, h("button", {
      class: "primary",
      onclick: action(async () => {
        const id = idFromName(name.value).slice(0, 30) || "agent";
        await api("POST", `apps?id=${encodeURIComponent(id)}`, {
          display_name: name.value.trim() || "Agent",
          scopes: ["schema:read", "sandboxes:write", "proposals:write"],
        });
        const t = await api("POST", `apps/${id}:issueToken`, {});
        const url = location.origin;
        const cmd = `claude mcp add --transport http homestead ${url}/mcp --header "Authorization: Bearer ${t.token}"`;
        out.replaceChildren(h("div", { class: "card" },
          h("p", {}, h("strong", {}, "Shown only now. "), "This token doesn't expire, so prefer signing in when the agent supports it."),
          h("pre", {}, t.token),
          h("button", { onclick: (e) => copy(t.token, e.currentTarget) }, "Copy token"),
          h("p", {}, "For example, in Claude Code:"),
          h("pre", {}, cmd),
          h("button", { onclick: (e) => copy(cmd, e.currentTarget) }, "Copy command"),
          h("p", { class: "muted" }, `To disconnect it, uninstall "${name.value.trim()}" under Apps.`)));
      }),
    }, "Connect")),
    out);
}

// ---------- connecting an agent (OAuth approval) ----------

async function authorizeView(id) {
  const req = await api("GET", `oauth-requests/${id}`);
  if (req.kind === "app") return connectAppView(id, req);
  const types = state.types.length ? state.types : (await api("GET", "types")).results;
  const readBox = h("input", { type: "checkbox" });
  const picks = types.filter((t) => t.name !== "people" || state.me.role === "admin").map((t) => {
    const box = h("input", { type: "checkbox", value: t.name });
    return { box, el: h("label", { class: "pick" }, box, title(t.name)) };
  });
  const hours = h("select", {}, h("option", { value: "3600" }, "1 hour"), h("option", { value: "14400" }, "4 hours"), h("option", { value: "86400" }, "1 day"));
  const readDetails = h("div", { hidden: true }, h("div", { class: "picks" }, ...picks.map((p) => p.el)), label("For", hours));
  readBox.addEventListener("change", () => { readDetails.hidden = !readBox.checked; });
  const out = h("div");
  const decide = (what) => action(async () => {
    const body = {};
    if (what === "approve" && readBox.checked) {
      body.read = picks.filter((p) => p.box.checked).map((p) => p.box.value);
      body.read_seconds = Number(hours.value);
    }
    const r = await api("POST", `oauth-requests/${id}:${what}`, body);
    out.replaceChildren(h("p", {}, what === "approve" ? "Connected. You can go back to the agent." : "Not connected."));
    location.href = r.redirect_uri;
  });
  show(h("div", { class: "center" },
    h("h1", {}, `Connect ${req.client_name}?`),
    h("div", { class: "card" },
      h("p", {}, h("strong", {}, req.client_name), " wants to build apps for ", h("strong", {}, state.homestead.display_name || "your Homestead"), "."),
      h("p", {}, "It will be able to:"),
      h("ul", {},
        h("li", {}, "See what kinds of records your Homestead keeps, and which apps are installed"),
        h("li", {}, "Build and test apps in practice copies with made-up data"),
        h("li", {}, "Suggest installing apps, which an admin approves under Proposals")),
      h("p", {}, "It won't see your family's real data unless you allow it below."),
      h("label", { class: "choice" }, readBox, h("span", {}, "Also let it read some real records for a while")),
      readDetails,
      h("p", { class: "muted" }, req.loopback
        ? "Signing in finishes in the agent on this computer. Only continue if you just started connecting an agent here."
        : `Signing in finishes at ${req.redirect_host}. Only continue if you trust that address.`),
      h("div", { class: "row" },
        h("button", { class: "primary", onclick: decide("approve") }, "Connect"),
        h("button", { onclick: decide("deny") }, "Don't connect")),
      out)));
}

// ---------- connecting a phone or web app ----------

async function connectAppView(id, req) {
  const admin = state.me.role === "admin";
  const out = h("div");
  const reqScopes = String(req.scope || "").split(/\s+/).filter(Boolean);
  const hasAiScope = Boolean(req.ai) || reqScopes.some((s) => s === "ai:use" || s === "ai:vision");
  const aiSettings = hasAiScope && admin
    ? await api("GET", "homestead/ai-settings").catch(() => ({ mode: "off" }))
    : null;
  const schemaPicker = collectionApprovalSection(
    req.app_key || req.client_id,
    req.collections,
    req.overlap_suggestions,
    admin && req.household !== "ready",
  );
  const decide = (what) => action(async () => {
    const payload = {};
    if (what === "approve") {
      const collection_resolutions = schemaPicker.resolutions();
      if (Object.keys(collection_resolutions).length) {
        payload.collection_resolutions = collection_resolutions;
      }
    }
    const r = await api("POST", `oauth-requests/${id}:${what}`, payload);
    if (what === "approve") await refreshTypes();
    out.replaceChildren(h("p", {}, what === "approve" ? "Connected. You can go back to the app." : "Not connected."));
    location.href = r.redirect_uri;
  });
  const who = req.publisher
    ? h("p", { class: "muted" }, `From ${req.publisher}`)
    : null;
  const household = {
    ready: null,
    pending: h("p", { class: "banner" }, "An admin hasn't allowed this app yet. You can connect now; it starts working once they do."),
    new: admin
      ? h("p", { class: "banner" }, "Connecting allows this app for the whole family: anyone can then connect it, and it acts for whoever does.")
      : h("p", { class: "banner" }, "An admin needs to allow this app for the family first. You can connect now, and we'll ask them; it starts working once they say yes."),
    more: admin
      ? h("p", { class: "banner" }, "This asks for more than the family allowed before. Connecting allows the rest too.")
      : h("p", { class: "banner" }, "This asks for more than the family allowed before. We'll ask an admin."),
    declined: admin
      ? h("p", { class: "banner" }, "An admin said no to this app before. Connecting allows it now.")
      : h("p", { class: "banner warn" }, "An admin said no to this app before. Connecting asks them again."),
  }[req.household];
  show(h("div", { class: "center" },
    h("h1", {}, `Connect ${req.client_name}?`),
    h("div", { class: "card" },
      who,
      h("p", { class: "banner" }, "This phone app runs outside your Homestead. Only share collections you're comfortable sending to it."),
      aiSettings ? aiPrivacySection(req.ai || null, hasAiScope, aiSettings) : null,
      h("p", {}, h("strong", {}, req.client_name), " wants to use ", h("strong", {}, state.homestead.display_name || "your Homestead"), " as you. It will be able to:"),
      h("ul", {}, ...req.permissions.map((p) => h("li", {}, p))),
      schemaPicker.el,
      h("p", { class: "muted" }, "It can never do more than you can."),
      household,
      h("p", { class: "muted" }, `Signing in finishes in ${req.redirect_host}.`),
      h("div", { class: "row" },
        h("button", { class: "primary", onclick: decide("approve") }, admin && req.household !== "ready" ? "Allow and connect" : "Connect"),
        h("button", { onclick: decide("deny") }, "Don't connect")),
      out)));
}

// ---------- member and guest home pages ----------

// Members see their Homestead's apps, anything shared with them, and their connected phone apps/agents.
async function memberView() {
  const [appsRes, sharesRes, connsRes, phone] = await Promise.all([
    api("GET", "apps").catch(() => ({ results: [] })),
    api("GET", "shares").catch(() => ({ results: [] })),
    api("GET", "agent-connections").catch(() => ({ results: [] })),
    phoneCard(),
  ]);
  const apps = (appsRes.results || []).filter((a) => a.has_pages && a.url);
  const shares = sharesRes.results || [];
  const conns = connsRes.results || [];
  const personId = state.me.principal.replace("people/", "");
  const who = state.me.display_name || personId;
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const passkeyMsg = h("span", { class: "muted" });
  const access = { ready: "Working", waiting: "Waiting for an admin", declined: "An admin said no" };
  const rows = conns.map((c) => h("tr", {},
    h("td", {}, c.client_name),
    h("td", { class: "muted" }, c.kind === "app" ? access[c.access] || "" : "Agent"),
    h("td", { class: "muted" }, c.last_used_time ? `Used ${when(c.last_used_time)}` : `Connected ${when(c.create_time)}`),
    h("td", {}, h("button", { class: "danger", onclick: action(async () => { await api("DELETE", c.path); memberView(); }) }, "Disconnect"))));
  show(h("div", { class: "home-narrow" },
    h("div", { class: "home-head" },
      h("div", {},
        h("h1", {}, homesteadTitle(state.homestead, "Your Homestead")),
        h("p", { class: "muted", style: "margin: 0" }, `Signed in as ${who}`)),
      h("div", { class: "row", style: "margin-top: 0" },
        passkeysOk
          ? h("button", {
              onclick: action(async () => {
                await registerPasskey(personId);
                passkeyMsg.textContent = "Passkey saved on this device.";
              }),
            }, "Add a passkey")
          : null,
        h("button", { onclick: action(async () => { await api("POST", "sessions:signOut", {}); location.reload(); }) }, "Sign out"))),
    installPwaBanner(() => memberView()),
    passkeyMsg,
    h("h2", {}, "Your apps"),
    apps.length
      ? appLauncherGrid(apps)
      : h("div", { class: "card" }, h("p", { class: "muted", style: "margin: 0" }, "No apps are installed yet. Once an admin installs an app, it will show up here.")),
    shares.length ? [h("h2", {}, "Shared with you"), sharesGrid(shares)] : null,
    h("h2", {}, "Ask an AI assistant"),
    await agentTasksSection({ allowList: false }),
    h("h2", {}, "Connected phone apps and assistants"),
    rows.length ? h("div", { class: "table" }, h("table", {}, h("tbody", {}, ...rows))) : h("p", { class: "muted" }, "None yet."),
    phone));
}

// Guests see only the pages shared with them.
async function guestView() {
  const shares = (await api("GET", "shares").catch(() => ({ results: [] }))).results || [];
  const personId = state.me.principal.replace("people/", "");
  const who = state.me.display_name || personId;
  const passkeysOk = Boolean(window.isSecureContext && window.PublicKeyCredential);
  const passkeyMsg = h("span", { class: "muted" });
  show(h("div", { class: "home-narrow" },
    h("div", { class: "home-head" },
      h("div", {},
        h("h1", {}, homesteadTitle(state.homestead, "Your Homestead")),
        h("p", { class: "muted", style: "margin: 0" }, `Signed in as ${who}`)),
      h("div", { class: "row", style: "margin-top: 0" },
        passkeysOk
          ? h("button", {
              onclick: action(async () => {
                await registerPasskey(personId);
                passkeyMsg.textContent = "Passkey saved on this device.";
              }),
            }, "Add a passkey")
          : null,
        h("button", { onclick: action(async () => { await api("POST", "sessions:signOut", {}); location.reload(); }) }, "Sign out"))),
    installPwaBanner(() => guestView()),
    passkeyMsg,
    h("h2", {}, "Shared with you"),
    shares.length
      ? sharesGrid(shares)
      : h("div", { class: "card" }, h("p", { class: "muted", style: "margin: 0" }, "Nothing is shared with you right now. When your family shares a page with you, it will appear here."))));
}

// The address phones use, as a code to scan.
async function phoneCard() {
  const c = await api("GET", "homestead:connectCode").catch(() => null);
  if (!c) return null;
  if (!c.phones_can_reach) {
    if (c.lan_url && c.lan_svg) {
      const img = h("img", { alt: `QR code for ${c.lan_url}`, width: 220, height: 220, src: `data:image/svg+xml;base64,${btoa(c.lan_svg)}` });
      return h("div", { class: "card" }, h("h2", {}, "Connect on home Wi-Fi"),
        h("p", {}, "On the same home Wi-Fi, scan this code on your phone or open:"),
        img, h("pre", {}, c.lan_url),
        h("p", { class: "muted" }, "Want to reach your Homestead away from home too? An admin can turn on a front door or Tailscale."));
    }
    return h("div", { class: "card" }, h("h2", {}, "Connect a phone app"),
      h("p", { class: "muted" }, "Phones reach your Homestead on home Wi-Fi or through its front door. Once an admin turns one on, the code to scan shows here."));
  }
  const img = h("img", { alt: `QR code for ${c.url}`, width: 220, height: 220, src: `data:image/svg+xml;base64,${btoa(c.svg)}` });
  return h("div", { class: "card" }, h("h2", {}, "Connect a phone app"),
    h("p", {}, "In an app that works with Homestead, choose to connect, then scan this or type the address:"),
    img, h("pre", {}, c.url));
}

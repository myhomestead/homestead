export type ColorSchemeMode = "system" | "light" | "dark";

export interface AccentPreset {
  id: string;
  label: string;
  hex: string;
  ink: string;
  soft: string;
  dark: string;
  darkInk: string;
  darkSoft: string;
}

export interface HomesteadSummary {
  display_name?: string;
  emblem?: string;
  accent_color?: string;
  [key: string]: unknown;
}

export const DEFAULT_EMBLEM = "🏡";
export const EMBLEM_OPTIONS = ["🏡", "🌲", "☀️", "🐝", "🌊", "🏔️", "🌻", "🦉"] as const;
export const DEFAULT_ACCENT_COLOR = "#2f6f4e";

export const ACCENT_PALETTE: AccentPreset[] = [
  { id: "forest", label: "Forest", hex: "#2f6f4e", ink: "#1f4f36", soft: "#e4f1ea", dark: "#52a87c", darkInk: "#7ec9a2", darkSoft: "#1a3025" },
  { id: "terracotta", label: "Terracotta", hex: "#b85437", ink: "#893b24", soft: "#faeae5", dark: "#e07a5c", darkInk: "#f3a38b", darkSoft: "#3a221b" },
  { id: "ocean", label: "Ocean", hex: "#25638f", ink: "#194769", soft: "#e3eff7", dark: "#5aa0d1", darkInk: "#8cc2e8", darkSoft: "#1a2e3d" },
  { id: "plum", label: "Plum", hex: "#6d458a", ink: "#4f2f66", soft: "#f0e8f6", dark: "#a87ec7", darkInk: "#c7a8de", darkSoft: "#2d2038" },
  { id: "amber", label: "Amber", hex: "#a6631b", ink: "#78450f", soft: "#f9efe2", dark: "#d99243", darkInk: "#ebb576", darkSoft: "#362614" },
  { id: "slate", label: "Slate", hex: "#3f556b", ink: "#2b3c4d", soft: "#e8edf2", dark: "#7c9ab8", darkInk: "#a4bdd6", darkSoft: "#202b36" },
];

export function getColorScheme(): ColorSchemeMode {
  try {
    const v = localStorage.getItem("homestead.colorScheme");
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

export function setColorScheme(mode: ColorSchemeMode, hs?: HomesteadSummary | null) {
  const clean: ColorSchemeMode = mode === "light" || mode === "dark" ? mode : "system";
  try {
    localStorage.setItem("homestead.colorScheme", clean);
  } catch {
    // ignore storage errors
  }
  applyTheme(hs);
}

export function isDarkActive(): boolean {
  const mode = getColorScheme();
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return Boolean(window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
}

export function homesteadEmblem(hs?: HomesteadSummary | null): string {
  const raw = hs && typeof hs.emblem === "string" ? hs.emblem.trim() : "";
  return (EMBLEM_OPTIONS as readonly string[]).includes(raw) ? raw : DEFAULT_EMBLEM;
}

export function accentEntry(hex?: string | null): AccentPreset {
  const norm = typeof hex === "string" ? hex.trim().toLowerCase() : "";
  return ACCENT_PALETTE.find((c) => c.hex === norm) || ACCENT_PALETTE[0];
}

export function homesteadTitle(hs?: HomesteadSummary | null, fallback = "Your Homestead"): string {
  const name = (hs && hs.display_name) || fallback;
  return `${homesteadEmblem(hs)} ${name}`;
}

export function applyTheme(hs?: HomesteadSummary | null) {
  const entry = accentEntry(hs?.accent_color);
  const root = document.documentElement;
  const scheme = getColorScheme();
  if (scheme === "light" || scheme === "dark") {
    root.setAttribute("data-theme", scheme);
  } else {
    root.removeAttribute("data-theme");
  }
  const dark = isDarkActive();
  root.classList.toggle("dark", dark);
  root.style.setProperty("--accent", dark ? entry.dark : entry.hex);
  root.style.setProperty("--accent-ink", dark ? entry.darkInk : entry.ink);
  root.style.setProperty("--accent-soft", dark ? entry.darkSoft : entry.soft);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", dark ? "#141816" : entry.hex);
}

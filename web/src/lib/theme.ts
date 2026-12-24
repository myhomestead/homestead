export type ColorSchemeMode = "system" | "light" | "dark";

export interface HomesteadSummary {
  display_name?: string;
  emblem?: string;
  accent_color?: string;
  [key: string]: unknown;
}

const listeners = new Set<(mode: ColorSchemeMode) => void>();

export function getColorScheme(): ColorSchemeMode {
  try {
    const v = localStorage.getItem("homestead.colorScheme");
    return v === "light" || v === "dark" ? v : "system";
  } catch {
    return "system";
  }
}

export function subscribeColorScheme(listener: (mode: ColorSchemeMode) => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function setColorScheme(mode: ColorSchemeMode, hs?: HomesteadSummary | null) {
  const clean: ColorSchemeMode = mode === "light" || mode === "dark" ? mode : "system";
  try {
    localStorage.setItem("homestead.colorScheme", clean);
  } catch {
    // ignore storage errors
  }
  applyTheme(hs);
  listeners.forEach((fn) => fn(clean));
}

export function isDarkActive(): boolean {
  const mode = getColorScheme();
  if (mode === "dark") return true;
  if (mode === "light") return false;
  return Boolean(window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
}

export function applyTheme(_hs?: HomesteadSummary | null) {
  const root = document.documentElement;
  const scheme = getColorScheme();
  if (scheme === "light" || scheme === "dark") {
    root.setAttribute("data-theme", scheme);
  } else {
    root.removeAttribute("data-theme");
  }
  const dark = isDarkActive();
  root.classList.toggle("dark", dark);
  const meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", dark ? "#0c0a09" : "#2f6f4e");
}

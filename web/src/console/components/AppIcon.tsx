import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

type AppArtworkKind =
  | "grocery"
  | "tagger"
  | "receipt"
  | "document"
  | "note"
  | "chore"
  | "calendar"
  | "photo"
  | "recipe"
  | "people"
  | "generic";

interface AppIconTheme {
  kind: AppArtworkKind;
  bgFrom: string;
  bgTo: string;
  glow: string;
}

const FALLBACK_THEMES: Array<{ bgFrom: string; bgTo: string; glow: string }> = [
  { bgFrom: "#3d86b8", bgTo: "#255e87", glow: "rgba(255,255,255,0.2)" },
  { bgFrom: "#7c6ec4", bgTo: "#534699", glow: "rgba(255,255,255,0.2)" },
  { bgFrom: "#34947a", bgTo: "#216b57", glow: "rgba(255,255,255,0.2)" },
  { bgFrom: "#cf783c", bgTo: "#9e5320", glow: "rgba(255,255,255,0.2)" },
  { bgFrom: "#b85980", bgTo: "#873959", glow: "rgba(255,255,255,0.2)" },
];

function resolveAppTheme(app: { id?: string; display_name?: string } | null | undefined): AppIconTheme {
  const id = String(app?.id || "");
  const name = String(app?.display_name || "");
  const key = `${id} ${name}`.toLowerCase();

  if (key.includes("grocery") || key.includes("shop") || key.includes("cart") || key.includes("pantry")) {
    return { kind: "grocery", bgFrom: "#3ca16b", bgTo: "#236f47", glow: "rgba(232,255,241,0.24)" };
  }
  if (key.includes("tagger") || key.includes("tag")) {
    return { kind: "tagger", bgFrom: "#e28839", bgTo: "#b35c16", glow: "rgba(255,243,224,0.24)" };
  }
  if (key.includes("receipt") || key.includes("expense") || key.includes("budget") || key.includes("finance")) {
    return { kind: "receipt", bgFrom: "#4489d1", bgTo: "#265e9e", glow: "rgba(230,244,255,0.24)" };
  }
  if (key.includes("document") || key.includes("file") || key.includes("vault")) {
    return { kind: "document", bgFrom: "#766bc9", bgTo: "#4d439e", glow: "rgba(240,238,255,0.24)" };
  }
  if (key.includes("note") || key.includes("journal")) {
    return { kind: "note", bgFrom: "#e0a934", bgTo: "#b07c14", glow: "rgba(255,250,224,0.26)" };
  }
  if (key.includes("chore") || key.includes("task") || key.includes("todo")) {
    return { kind: "chore", bgFrom: "#d95b5f", bgTo: "#a8363a", glow: "rgba(255,235,236,0.24)" };
  }
  if (key.includes("calendar") || key.includes("schedule") || key.includes("event")) {
    return { kind: "calendar", bgFrom: "#d95b5f", bgTo: "#a8363a", glow: "rgba(255,235,236,0.24)" };
  }
  if (key.includes("photo") || key.includes("media") || key.includes("gallery")) {
    return { kind: "photo", bgFrom: "#40a5c2", bgTo: "#247690", glow: "rgba(230,250,255,0.24)" };
  }
  if (key.includes("recipe") || key.includes("meal") || key.includes("kitchen") || key.includes("cook")) {
    return { kind: "recipe", bgFrom: "#d6694b", bgTo: "#a14228", glow: "rgba(255,239,232,0.24)" };
  }
  if (key.includes("people") || key.includes("contact") || key.includes("family") || key.includes("directory")) {
    return { kind: "people", bgFrom: "#885cb0", bgTo: "#5c3680", glow: "rgba(245,236,255,0.24)" };
  }

  let hash = 0;
  for (let i = 0; i < id.length; i++) {
    hash = (hash * 31 + id.charCodeAt(i)) | 0;
  }
  const palette = FALLBACK_THEMES[Math.abs(hash) % FALLBACK_THEMES.length];
  return { kind: "generic", ...palette };
}

function renderIllustratedGlyph(kind: AppArtworkKind): ReactNode {
  switch (kind) {
    case "grocery":
      return (
        <g>
          {/* Woven market basket + fresh leaf */}
          <path
            d="M15 26 C15 24.3 16.3 23 18 23 H46 C47.7 23 49 24.3 49 26 L45.5 43 C45 45.4 43 47 40.5 47 H23.5 C21 47 19 45.4 18.5 43 Z"
            fill="rgba(255,255,255,0.95)"
          />
          <path
            d="M23 23 L28 15 M41 23 L36 15"
            stroke="rgba(255,255,255,0.9)"
            strokeWidth="3"
            strokeLinecap="round"
          />
          <path
            d="M32 23 C32 17.5 36.5 14 41 14 C40.5 18.5 37 22 32 23 Z"
            fill="#d9f7e4"
          />
          <path
            d="M24 31 H40 M25.5 38 H38.5"
            stroke="#247249"
            strokeWidth="2.4"
            strokeLinecap="round"
            opacity="0.45"
          />
        </g>
      );
    case "receipt":
      return (
        <g>
          {/* Scalloped paper receipt with crisp lines & coin accent */}
          <path
            d="M19 15 C19 13.9 19.9 13 21 13 H43 C44.1 13 45 13.9 45 15 V49 L41 46.2 L36.5 49 L32 46.2 L27.5 49 L23 46.2 L19 49 Z"
            fill="rgba(255,255,255,0.96)"
          />
          <rect x="24" y="21" width="16" height="3" rx="1.5" fill="#265e9e" opacity="0.55" />
          <rect x="24" y="28" width="11" height="2.6" rx="1.3" fill="#265e9e" opacity="0.32" />
          <rect x="24" y="34" width="16" height="2.6" rx="1.3" fill="#265e9e" opacity="0.32" />
          <circle cx="38.5" cy="39.5" r="3" fill="#4489d1" />
        </g>
      );
    case "document":
      return (
        <g>
          {/* Layered archival folder & crisp sheet */}
          <rect x="21" y="13" width="24" height="32" rx="4.5" fill="rgba(255,255,255,0.45)" />
          <path
            d="M18 19 C18 16.8 19.8 15 22 15 H35 L45 25 V46 C45 48.2 43.2 50 41 50 H22 C19.8 50 18 48.2 18 46 Z"
            fill="rgba(255,255,255,0.96)"
          />
          <path d="M35 15 V25 H45" fill="#dcd9f8" />
          <rect x="24" y="30" width="15" height="2.8" rx="1.4" fill="#4d439e" opacity="0.55" />
          <rect x="24" y="36.5" width="11" height="2.8" rx="1.4" fill="#4d439e" opacity="0.32" />
        </g>
      );
    case "recipe":
      return (
        <g>
          {/* Warm earthenware pot & aromatic steam */}
          <path
            d="M25 19 C25 16.5 27.5 15.5 27.5 13 M32 18 C32 15.5 34.5 14.5 34.5 12 M39 19 C39 16.5 41.5 15.5 41.5 13"
            stroke="rgba(255,255,255,0.85)"
            strokeWidth="2.4"
            strokeLinecap="round"
          />
          <path
            d="M17 27 H47 V36 C47 43.2 41.2 49 34 49 H30 C22.8 49 17 43.2 17 36 Z"
            fill="rgba(255,255,255,0.96)"
          />
          <rect x="13" y="25" width="38" height="4.5" rx="2.25" fill="#ffe6dc" />
          <path
            d="M25 36.5 Q32 41 39 36.5"
            stroke="#a14228"
            strokeWidth="2.4"
            strokeLinecap="round"
            opacity="0.45"
          />
        </g>
      );
    case "people":
      return (
        <g>
          <circle cx="24" cy="26" r="5.5" fill="rgba(255,255,255,0.65)" />
          <path
            d="M15 44 C15 38.5 19 35 24 35 C27 35 29.5 36.2 31 38"
            fill="rgba(255,255,255,0.6)"
          />
          <circle cx="38" cy="24" r="7" fill="rgba(255,255,255,0.96)" />
          <path
            d="M26 47 C26 40 31.4 35.5 38 35.5 C44.6 35.5 50 40 50 47 Z"
            fill="rgba(255,255,255,0.96)"
          />
        </g>
      );
    case "tagger":
      return (
        <g>
          <path
            d="M18 22 C18 19.8 19.8 18 22 18 H33.5 L48 32.5 C49.5 34 49.5 36.5 48 38 L38 48 C36.5 49.5 34 49.5 32.5 48 L18 33.5 Z"
            fill="rgba(255,255,255,0.96)"
          />
          <circle cx="26.5" cy="26.5" r="3" fill="#b35c16" opacity="0.65" />
          <path
            d="M29 36 L36 29 M33.5 40.5 L40.5 33.5"
            stroke="#b35c16"
            strokeWidth="2.4"
            strokeLinecap="round"
            opacity="0.4"
          />
        </g>
      );
    case "note":
      return (
        <g>
          <rect x="17" y="15" width="30" height="34" rx="6" fill="rgba(255,255,255,0.96)" />
          <rect x="23" y="23" width="18" height="2.8" rx="1.4" fill="#b07c14" opacity="0.55" />
          <rect x="23" y="30" width="14" height="2.8" rx="1.4" fill="#b07c14" opacity="0.35" />
          <rect x="23" y="37" width="10" height="2.8" rx="1.4" fill="#b07c14" opacity="0.35" />
        </g>
      );
    case "calendar":
      return (
        <g>
          <rect x="16" y="18" width="32" height="30" rx="6" fill="rgba(255,255,255,0.96)" />
          <path d="M16 24 C16 20.7 18.7 18 22 18 H42 C45.3 18 48 20.7 48 24 V27 H16 Z" fill="#ffd9db" />
          <rect x="23" y="13" width="3.5" height="8" rx="1.75" fill="#fff" />
          <rect x="37.5" y="13" width="3.5" height="8" rx="1.75" fill="#fff" />
          <circle cx="32" cy="37" r="4.5" fill="#d95b5f" />
        </g>
      );
    case "photo":
      return (
        <g>
          <rect x="15" y="17" width="34" height="30" rx="6" fill="rgba(255,255,255,0.96)" />
          <circle cx="25" cy="26" r="3.5" fill="#e0a934" />
          <path
            d="M19 42 L29 31 L36 38 L40 34 L45 42 Z"
            fill="#247690"
            opacity="0.72"
          />
        </g>
      );
    case "chore":
      return (
        <g>
          <rect x="16" y="16" width="32" height="32" rx="8" fill="rgba(255,255,255,0.96)" />
          <path
            d="M24 32.5 L29.5 38 L40.5 26"
            stroke="#a8363a"
            strokeWidth="4"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </g>
      );
    default:
      return (
        <g>
          <rect x="17" y="17" width="13" height="13" rx="4" fill="rgba(255,255,255,0.96)" />
          <rect x="34" y="17" width="13" height="13" rx="4" fill="rgba(255,255,255,0.62)" />
          <rect x="17" y="34" width="13" height="13" rx="4" fill="rgba(255,255,255,0.62)" />
          <circle cx="40.5" cy="40.5" r="6.5" fill="rgba(255,255,255,0.96)" />
        </g>
      );
  }
}

interface AppIconProps {
  app: { id?: string; display_name?: string; icon_url?: string; artwork_url?: string };
  size?: "sm" | "md" | "lg";
  className?: string;
}

const SIZE_CLASSES = {
  sm: "size-10 rounded-[24%]",
  md: "size-14 rounded-[24%]",
  lg: "size-[68px] sm:size-[76px] rounded-[24%]",
};

export function AppIcon({ app, size = "lg", className }: AppIconProps) {
  const customArt = app?.artwork_url || app?.icon_url;
  const theme = resolveAppTheme(app);
  const boxClass = SIZE_CLASSES[size];

  if (customArt) {
    return (
      <span
        aria-hidden="true"
        className={cn(
          "relative inline-flex aspect-square shrink-0 overflow-hidden bg-muted shadow-sm ring-1 ring-inset ring-black/5 dark:ring-white/10",
          boxClass,
          className,
        )}
      >
        <img src={customArt} alt="" className="size-full object-cover" />
      </span>
    );
  }

  return (
    <span
      aria-hidden="true"
      className={cn(
        "relative inline-flex aspect-square shrink-0 items-center justify-center overflow-hidden shadow-sm ring-1 ring-inset ring-white/25",
        boxClass,
        className,
      )}
      style={{
        backgroundImage: `radial-gradient(85% 85% at 20% 12%, ${theme.glow}, transparent 68%), linear-gradient(145deg, ${theme.bgFrom}, ${theme.bgTo})`,
      }}
    >
      <svg viewBox="0 0 64 64" fill="none" className="size-full">
        {renderIllustratedGlyph(theme.kind)}
      </svg>
    </span>
  );
}

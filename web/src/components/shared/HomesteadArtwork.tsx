import { cn } from "@/lib/utils";

export type ArtworkVariant =
  | "apps"
  | "data"
  | "proposals"
  | "shares"
  | "people"
  | "studio"
  | "home";

interface SpotArtworkProps {
  variant: ArtworkVariant;
  className?: string;
}

/**
 * Hand-crafted, theme-aware editorial spot illustrations for empty states
 * and quiet workspace moments. Uses Homestead's live `--accent` and neutral
 * surface tokens so artwork adapts naturally to light mode, dark mode, and
 * every household color palette.
 */
export function SpotArtwork({ variant, className }: SpotArtworkProps) {
  return (
    <svg
      width={112}
      height={80}
      viewBox="0 0 120 88"
      fill="none"
      aria-hidden="true"
      className={cn("h-20 w-28 shrink-0 select-none", className)}
    >
      {/* Soft organic paper wash behind every spot illustration */}
      <ellipse cx="60" cy="52" rx="44" ry="26" fill="var(--accent-soft)" opacity="0.85" />

      {variant === "apps" && (
        <g>
          {/* Three layered painted app tiles */}
          <rect
            x="22"
            y="26"
            width="28"
            height="28"
            rx="8"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
            transform="rotate(-7 36 40)"
          />
          <circle cx="35" cy="39" r="5" fill="#d4674a" opacity="0.85" />

          <rect
            x="70"
            y="28"
            width="28"
            height="28"
            rx="8"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
            transform="rotate(8 84 42)"
          />
          <path
            d="M78 43 L83 37 L90 45"
            stroke="#4388d1"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />

          <rect
            x="44"
            y="18"
            width="34"
            height="34"
            rx="10"
            fill="var(--accent)"
          />
          {/* Subtle botanical leaf inside center tile */}
          <path
            d="M61 44 V32 M61 36 C61 31 67 28 70 28 C70 33 66 37 61 37 M61 40 C61 35 55 32 52 32 C52 37 56 41 61 41"
            stroke="var(--primary-foreground)"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          {/* Grounding shadow line */}
          <path d="M36 66 H84" stroke="var(--border)" strokeWidth="1.5" strokeLinecap="round" />
        </g>
      )}

      {variant === "data" && (
        <g>
          {/* Archival card stack */}
          <rect
            x="30"
            y="18"
            width="60"
            height="46"
            rx="9"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
          />
          <path d="M30 31 H90" stroke="var(--border)" strokeWidth="1.5" />
          <circle cx="40" cy="24.5" r="2.2" fill="var(--accent)" />
          <rect x="46" y="23" width="22" height="3" rx="1.5" fill="var(--muted-foreground)" opacity="0.4" />
          {/* Ledger lines */}
          <rect x="39" y="39" width="28" height="3" rx="1.5" fill="var(--foreground)" opacity="0.22" />
          <rect x="39" y="47" width="42" height="3" rx="1.5" fill="var(--foreground)" opacity="0.14" />
          <rect x="39" y="55" width="22" height="3" rx="1.5" fill="var(--foreground)" opacity="0.14" />
          {/* Botanical bookmark */}
          <path
            d="M78 14 V26 L82 23 L86 26 V14 Z"
            fill="var(--accent)"
          />
        </g>
      )}

      {variant === "proposals" && (
        <g>
          {/* Warm envelope + botanical seal */}
          <rect
            x="24"
            y="26"
            width="72"
            height="44"
            rx="9"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
          />
          <path
            d="M27 29 L60 51 L93 29"
            stroke="var(--border)"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <circle cx="60" cy="49" r="9.5" fill="var(--accent)" />
          <path
            d="M56.2 49.2 L58.8 51.8 L64.2 46.2"
            stroke="var(--primary-foreground)"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </g>
      )}

      {variant === "shares" && (
        <g>
          {/* Welcoming arched window with warm light */}
          <path
            d="M38 66 V40 C38 27.8 47.8 18 60 18 C72.2 18 82 27.8 82 40 V66 Z"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
          />
          <path
            d="M44 66 V40 C44 31.2 51.2 24 60 24 C68.8 24 76 31.2 76 40 V66"
            fill="var(--accent-soft)"
          />
          <path d="M60 24 V66 M44 45 H76" stroke="var(--card)" strokeWidth="2" />
          <circle cx="60" cy="36" r="4" fill="#d99243" opacity="0.85" />
          <path d="M32 66 H88" stroke="var(--accent)" strokeWidth="2" strokeLinecap="round" />
        </g>
      )}

      {variant === "people" && (
        <g>
          {/* Three warm avatars around a hearth arc */}
          <circle cx="38" cy="40" r="10" fill="var(--card)" stroke="var(--border)" strokeWidth="1.5" />
          <circle cx="38" cy="37" r="3.5" fill="#d4674a" opacity="0.8" />
          <path d="M32.5 46 C34 43 42 43 43.5 46" stroke="#d4674a" strokeWidth="2" strokeLinecap="round" />

          <circle cx="82" cy="40" r="10" fill="var(--card)" stroke="var(--border)" strokeWidth="1.5" />
          <circle cx="82" cy="37" r="3.5" fill="#4388d1" opacity="0.8" />
          <path d="M76.5 46 C78 43 86 43 87.5 46" stroke="#4388d1" strokeWidth="2" strokeLinecap="round" />

          <circle cx="60" cy="34" r="13" fill="var(--accent)" />
          <circle cx="60" cy="30.5" r="4.2" fill="var(--primary-foreground)" />
          <path
            d="M52.5 41.5 C54.5 37.5 65.5 37.5 67.5 41.5"
            stroke="var(--primary-foreground)"
            strokeWidth="2.2"
            strokeLinecap="round"
          />
          <path d="M30 62 Q60 54 90 62" stroke="var(--border)" strokeWidth="1.5" strokeLinecap="round" />
        </g>
      )}

      {variant === "studio" && (
        <g>
          {/* Open sketchbook + colored swatches */}
          <path
            d="M24 26 C35 23 48 24 60 30 C72 24 85 23 96 26 V64 C85 61 72 62 60 68 C48 62 35 61 24 64 Z"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
            strokeLinejoin="round"
          />
          <path d="M60 30 V68" stroke="var(--border)" strokeWidth="1.5" />
          <rect x="33" y="34" width="18" height="12" rx="3" fill="var(--accent-soft)" />
          <circle cx="39" cy="40" r="3" fill="var(--accent)" />
          <rect x="33" y="51" width="16" height="2.5" rx="1.25" fill="var(--muted-foreground)" opacity="0.35" />
          <circle cx="72" cy="38" r="4" fill="#d4674a" opacity="0.85" />
          <circle cx="83" cy="38" r="4" fill="#d99243" opacity="0.85" />
          <rect x="68" y="48" width="19" height="3" rx="1.5" fill="var(--muted-foreground)" opacity="0.35" />
          <rect x="68" y="54" width="13" height="3" rx="1.5" fill="var(--muted-foreground)" opacity="0.22" />
        </g>
      )}

      {variant === "home" && (
        <g>
          {/* Minimalist botanical house */}
          <path
            d="M34 44 L60 22 L86 44 V66 H34 Z"
            fill="var(--card)"
            stroke="var(--border)"
            strokeWidth="1.5"
            strokeLinejoin="round"
          />
          <path
            d="M29 45 L60 19 L91 45"
            stroke="var(--accent)"
            strokeWidth="2.5"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path
            d="M53 66 V51 C53 47.7 56.1 45 60 45 C63.9 45 67 47.7 67 51 V66 Z"
            fill="var(--accent)"
          />
          <circle cx="60" cy="35" r="3.5" fill="#d99243" opacity="0.9" />
          <path d="M24 66 H96" stroke="var(--border)" strokeWidth="1.5" strokeLinecap="round" />
        </g>
      )}
    </svg>
  );
}

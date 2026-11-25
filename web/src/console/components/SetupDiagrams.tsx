import { useState, type CSSProperties } from "react";
import { Cloud, Globe, Home, KeyRound, Lock, ShieldCheck, Smartphone, Sparkles, Wifi } from "lucide-react";
import { cn } from "@/lib/utils";

type TopologyFocus = "home" | "phones" | "door";

const TOPOLOGY_NOTES: Record<TopologyFocus, { title: string; body: string }> = {
  home: {
    title: "Lives on this computer",
    body: "Your apps, notes, and files stay in one private place at home — no cloud accounts or monthly fees.",
  },
  phones: {
    title: "Instant on family phones",
    body: "Scan one QR code over home Wi-Fi to open your apps on any phone with no passwords to remember.",
  },
  door: {
    title: "Private by default, reachable when you want",
    body: "Stay 100% on home Wi-Fi, or open an encrypted front door later to connect away from home.",
  },
};

export function HomeTopologyDiagram({
  emblem = "🏡",
  homesteadName = "Your Homestead",
  className,
}: {
  emblem?: string;
  homesteadName?: string;
  className?: string;
}) {
  const [focus, setFocus] = useState<TopologyFocus>("home");
  const note = TOPOLOGY_NOTES[focus];

  return (
    <div
      className={cn(
        "rounded-2xl border border-border/80 bg-card/90 p-4 shadow-xs backdrop-blur-xs",
        className,
      )}
    >
      <div className="relative overflow-hidden rounded-xl border border-border/60 bg-gradient-to-br from-accent/60 via-background to-background px-3 py-4">
        <svg
          viewBox="0 0 420 146"
          className="h-auto w-full select-none"
          role="img"
          aria-label="Diagram showing your Homestead running on this computer, connecting to family phones over home Wi-Fi, with an optional encrypted front door."
        >
          <defs>
            <radialGradient id="hs-home-glow" cx="50%" cy="50%" r="50%">
              <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.24" />
              <stop offset="100%" stopColor="var(--accent)" stopOpacity="0" />
            </radialGradient>
          </defs>

          {/* Ambient glow behind home */}
          <circle cx="210" cy="72" r="56" fill="url(#hs-home-glow)" />

          {/* Pulsing Wi-Fi rings */}
          <circle
            cx="210"
            cy="72"
            r="34"
            fill="none"
            stroke="var(--accent)"
            strokeOpacity="0.4"
            strokeWidth="1.5"
            className="hs-anim-ring"
          />
          <circle
            cx="210"
            cy="72"
            r="34"
            fill="none"
            stroke="var(--accent)"
            strokeOpacity="0.32"
            strokeWidth="1.5"
            className="hs-anim-ring-delay"
          />

          {/* Connection path: Home -> Phones (Home Wi-Fi) */}
          <path
            d="M 176 72 C 142 72, 126 52, 96 52"
            fill="none"
            stroke="var(--accent)"
            strokeWidth="2"
            strokeDasharray="5 5"
            strokeLinecap="round"
            className="hs-anim-dash"
          />
          <path
            d="M 176 76 C 146 78, 130 98, 102 98"
            fill="none"
            stroke="var(--accent)"
            strokeOpacity="0.65"
            strokeWidth="1.75"
            strokeDasharray="5 5"
            strokeLinecap="round"
            className="hs-anim-dash"
          />

          {/* Connection path: Home -> Optional Front Door */}
          <path
            d="M 244 72 C 280 72, 294 72, 326 72"
            fill="none"
            stroke="var(--muted-foreground)"
            strokeOpacity="0.55"
            strokeWidth="1.75"
            strokeDasharray="4 5"
            strokeLinecap="round"
          />

          {/* Left nodes: Family phones */}
          <g
            onMouseEnter={() => setFocus("phones")}
            onClick={() => setFocus("phones")}
            className="cursor-pointer"
          >
            <g className="hs-anim-float">
              <rect
                x="44"
                y="30"
                width="48"
                height="44"
                rx="12"
                fill="var(--card)"
                stroke={focus === "phones" ? "var(--accent)" : "var(--border)"}
                strokeWidth={focus === "phones" ? "2" : "1.25"}
              />
              <rect x="61" y="38" width="14" height="22" rx="3" fill="var(--accent-soft)" stroke="var(--accent)" strokeWidth="1.4" />
              <circle cx="68" cy="56" r="1.2" fill="var(--accent)" />
              <text x="68" y="69" textAnchor="middle" fontSize="8" fill="var(--muted-foreground)" fontWeight="600">
                Your phone
              </text>
            </g>

            <g className="hs-anim-float-delay">
              <rect
                x="56"
                y="82"
                width="46"
                height="36"
                rx="11"
                fill="var(--card)"
                stroke={focus === "phones" ? "var(--accent)" : "var(--border)"}
                strokeWidth={focus === "phones" ? "1.8" : "1.15"}
              />
              <rect x="73" y="88" width="12" height="18" rx="2.5" fill="var(--accent-soft)" stroke="var(--accent)" strokeWidth="1.2" />
              <text x="79" y="114" textAnchor="middle" fontSize="7.5" fill="var(--muted-foreground)" fontWeight="600">
                Family
              </text>
            </g>
          </g>

          {/* Center node: Your Homestead */}
          <g
            onMouseEnter={() => setFocus("home")}
            onClick={() => setFocus("home")}
            className="cursor-pointer"
          >
            <rect
              x="176"
              y="38"
              width="68"
              height="68"
              rx="20"
              fill="var(--accent)"
              stroke="var(--card)"
              strokeWidth="3"
            />
            <text x="210" y="79" textAnchor="middle" fontSize="27">
              {emblem}
            </text>
            <rect
              x="154"
              y="112"
              width="112"
              height="20"
              rx="10"
              fill="var(--card)"
              stroke="var(--border)"
              strokeWidth="1"
            />
            <text
              x="210"
              y="125"
              textAnchor="middle"
              fontSize="9.5"
              fill="var(--foreground)"
              fontWeight="600"
            >
              {homesteadName.length > 18 ? `${homesteadName.slice(0, 17)}…` : homesteadName}
            </text>
          </g>

          {/* Right node: Optional Front Door */}
          <g
            onMouseEnter={() => setFocus("door")}
            onClick={() => setFocus("door")}
            className="cursor-pointer"
          >
            <rect
              x="326"
              y="44"
              width="66"
              height="56"
              rx="14"
              fill="var(--card)"
              stroke={focus === "door" ? "var(--accent)" : "var(--border)"}
              strokeWidth={focus === "door" ? "2" : "1.25"}
              strokeDasharray={focus === "door" ? undefined : "4 3"}
            />
            <path
              d="M 351 74 V 63 A 8 8 0 0 1 367 63 V 74 Z"
              fill="var(--accent-soft)"
              stroke="var(--accent)"
              strokeWidth="1.4"
            />
            <circle cx="363" cy="68" r="1.3" fill="var(--accent)" />
            <text x="359" y="88" textAnchor="middle" fontSize="8" fill="var(--muted-foreground)" fontWeight="600">
              Front door
            </text>
            <text x="359" y="96" textAnchor="middle" fontSize="7" fill="var(--muted-foreground)">
              (optional)
            </text>
          </g>

          {/* Wi-Fi label pill */}
          <rect x="115" y="24" width="52" height="16" rx="8" fill="var(--card)" stroke="var(--border)" strokeWidth="1" />
          <text x="141" y="35" textAnchor="middle" fontSize="8" fill="var(--accent-ink)" fontWeight="600">
            Home Wi-Fi
          </text>
        </svg>
      </div>

      {/* Interactive 1-line focus switcher */}
      <div className="mt-3 flex flex-wrap gap-1.5">
        {(
          [
            { id: "home", label: "Private at home", icon: Home },
            { id: "phones", label: "Family phones", icon: Smartphone },
            { id: "door", label: "Optional front door", icon: Globe },
          ] as const
        ).map(({ id, label, icon: Icon }) => {
          const active = focus === id;
          return (
            <button
              key={id}
              type="button"
              onClick={() => setFocus(id)}
              className={cn(
                "inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs font-medium transition-colors",
                active
                  ? "border-primary/40 bg-accent text-accent-foreground"
                  : "border-border bg-background/70 text-muted-foreground hover:text-foreground",
              )}
            >
              <Icon className="size-3" />
              {label}
            </button>
          );
        })}
      </div>
      <p className="mt-2 text-xs leading-relaxed text-muted-foreground">
        <span className="font-medium text-foreground">{note.title}: </span>
        {note.body}
      </p>
    </div>
  );
}

export function AppMeshDiagram({
  installedIds = [],
  className,
}: {
  installedIds?: string[];
  className?: string;
}) {
  const hasGrocery = installedIds.some((id) => id.includes("grocery"));
  const hasRecipes = installedIds.some((id) => id.includes("recipe"));
  const hasReceipts = installedIds.some((id) => id.includes("receipt") && !id.includes("tagger"));
  const hasTagger = installedIds.some((id) => id.includes("tagger"));
  const kitchenMeshed = hasGrocery && hasRecipes;
  const receiptsMeshed = hasReceipts && hasTagger;

  return (
    <div
      className={cn(
        "rounded-xl border border-border/80 bg-gradient-to-r from-accent/45 via-card to-card p-3.5",
        className,
      )}
    >
      <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="min-w-0 flex-1 space-y-1">
          <div className="inline-flex items-center gap-1.5 text-xs font-semibold text-accent-foreground">
            <Sparkles className="size-3.5 text-primary" />
            Apps that share one family database
          </div>
          <p className="text-xs leading-relaxed text-muted-foreground">
            Instead of trapping data in separate silos, your apps work together—like{" "}
            <span className="font-medium text-foreground">Recipes</span> sending ingredients to{" "}
            <span className="font-medium text-foreground">Grocery List</span>, or{" "}
            <span className="font-medium text-foreground">Receipt Tagger</span> organizing{" "}
            <span className="font-medium text-foreground">Receipts</span>.
          </p>
        </div>

        <svg
          viewBox="0 0 216 86"
          className="h-20 w-52 shrink-0 self-center select-none"
          role="img"
          aria-label="Diagram showing apps connecting to one shared family database"
        >
          {/* Curved links into the shared Family Vault */}
          <path
            d="M 46 28 C 46 52, 86 52, 108 58"
            fill="none"
            stroke="var(--accent)"
            strokeWidth={kitchenMeshed ? "2.4" : "1.6"}
            strokeOpacity={kitchenMeshed ? "1" : "0.55"}
            strokeDasharray="4 4"
            className="hs-anim-dash"
          />
          <path
            d="M 108 28 V 58"
            fill="none"
            stroke="var(--accent)"
            strokeWidth={hasGrocery || hasRecipes ? "2.2" : "1.6"}
            strokeOpacity={hasGrocery || hasRecipes ? "0.95" : "0.5"}
            strokeDasharray="4 4"
            className="hs-anim-dash"
          />
          <path
            d="M 170 28 C 170 52, 130 52, 108 58"
            fill="none"
            stroke="var(--accent)"
            strokeWidth={receiptsMeshed ? "2.4" : "1.6"}
            strokeOpacity={receiptsMeshed ? "1" : "0.55"}
            strokeDasharray="4 4"
            className="hs-anim-dash"
          />

          {/* Top app pills */}
          <g>
            <rect
              x="12"
              y="6"
              width="66"
              height="22"
              rx="11"
              fill={hasRecipes ? "var(--accent)" : "var(--card)"}
              stroke={hasRecipes ? "var(--accent)" : "var(--border)"}
              strokeWidth="1.25"
            />
            <text
              x="45"
              y="20"
              textAnchor="middle"
              fontSize="8.5"
              fontWeight="600"
              fill={hasRecipes ? "var(--primary-foreground)" : "var(--foreground)"}
            >
              Recipes
            </text>
          </g>

          <g>
            <rect
              x="82"
              y="6"
              width="52"
              height="22"
              rx="11"
              fill={hasGrocery ? "var(--accent)" : "var(--card)"}
              stroke={hasGrocery ? "var(--accent)" : "var(--border)"}
              strokeWidth="1.25"
            />
            <text
              x="108"
              y="20"
              textAnchor="middle"
              fontSize="8.5"
              fontWeight="600"
              fill={hasGrocery ? "var(--primary-foreground)" : "var(--foreground)"}
            >
              Grocery
            </text>
          </g>

          <g>
            <rect
              x="138"
              y="6"
              width="66"
              height="22"
              rx="11"
              fill={hasReceipts || hasTagger ? "var(--accent)" : "var(--card)"}
              stroke={hasReceipts || hasTagger ? "var(--accent)" : "var(--border)"}
              strokeWidth="1.25"
            />
            <text
              x="171"
              y="20"
              textAnchor="middle"
              fontSize="8.5"
              fontWeight="600"
              fill={hasReceipts || hasTagger ? "var(--primary-foreground)" : "var(--foreground)"}
            >
              Receipts
            </text>
          </g>

          {/* Shared Family Vault base */}
          <rect
            x="44"
            y="56"
            width="128"
            height="24"
            rx="12"
            fill="var(--accent-soft)"
            stroke="var(--accent)"
            strokeWidth="1.5"
          />
          <text x="108" y="71.5" textAnchor="middle" fontSize="9.2" fontWeight="700" fill="var(--accent-ink)">
            One Private Family Vault
          </text>
        </svg>
      </div>
    </div>
  );
}

export function SafetyNetDiagram({
  folderLabel = "Backup folder",
  keySaved = false,
  backupDone = false,
  className,
}: {
  folderLabel?: string;
  keySaved?: boolean;
  backupDone?: boolean;
  className?: string;
}) {
  const shortFolder = folderLabel.length > 18 ? `${folderLabel.slice(0, 17)}…` : folderLabel;

  return (
    <div
      className={cn(
        "rounded-2xl border border-border/80 bg-gradient-to-b from-accent/40 via-card to-card p-4",
        className,
      )}
    >
      <svg
        viewBox="0 0 420 124"
        className="mx-auto h-auto w-full max-w-md select-none"
        role="img"
        aria-label="Diagram showing Homestead data encrypted daily into a backup folder, with your recovery key unlocking both."
      >
        {/* Top transfer track: Homestead -> Backup folder */}
        <line
          x1="126"
          y1="38"
          x2="288"
          y2="38"
          stroke="var(--accent)"
          strokeOpacity="0.45"
          strokeWidth="2"
          strokeDasharray="5 5"
          className="hs-anim-dash"
        />

        {/* Animated encrypted packet gliding from Home to Backup folder */}
        <g className="hs-anim-packet">
          <rect x="136" y="27" width="22" height="22" rx="7" fill="var(--accent)" />
          <path
            d="M 143 38 V 35.5 A 4 4 0 0 1 151 35.5 V 38"
            fill="none"
            stroke="var(--primary-foreground)"
            strokeWidth="1.5"
            strokeLinecap="round"
          />
          <rect x="141.5" y="37.5" width="11" height="7.5" rx="1.8" fill="var(--primary-foreground)" />
        </g>

        <text x="207" y="21" textAnchor="middle" fontSize="8.5" fontWeight="600" fill="var(--accent-ink)">
          Encrypted daily
        </text>

        {/* Vertical stem from Recovery Key up to the lock track */}
        <line
          x1="207"
          y1="82"
          x2="207"
          y2="46"
          stroke={keySaved ? "var(--ok)" : "var(--accent)"}
          strokeWidth="1.75"
          strokeDasharray="3 3"
        />
        <polygon
          points="207,43 203,50 211,50"
          fill={keySaved ? "var(--ok)" : "var(--accent)"}
        />

        {/* Left Node: Your Homestead */}
        <rect
          x="16"
          y="16"
          width="110"
          height="44"
          rx="12"
          fill="var(--card)"
          stroke="var(--border)"
          strokeWidth="1.35"
        />
        <text x="34" y="42" fontSize="16">
          🏡
        </text>
        <text x="56" y="36" fontSize="9.5" fontWeight="700" fill="var(--foreground)">
          Homestead
        </text>
        <text x="56" y="48" fontSize="8" fill="var(--muted-foreground)">
          Encrypted data
        </text>

        {/* Right Node: Backup Folder */}
        <rect
          x="290"
          y="16"
          width="114"
          height="44"
          rx="12"
          fill={backupDone ? "var(--ok-soft)" : "var(--card)"}
          stroke={backupDone ? "var(--ok)" : "var(--border)"}
          strokeWidth="1.35"
        />
        <text x="307" y="42" fontSize="15">
          {backupDone ? "✅" : "☁️"}
        </text>
        <text x="328" y="36" fontSize="9.2" fontWeight="700" fill={backupDone ? "var(--ok-ink)" : "var(--foreground)"}>
          {shortFolder}
        </text>
        <text x="328" y="48" fontSize="8" fill={backupDone ? "var(--ok-ink)" : "var(--muted-foreground)"}>
          Locked copies only
        </text>

        {/* Bottom Node: Your Recovery Key */}
        <rect
          x="120"
          y="82"
          width="174"
          height="34"
          rx="11"
          fill={keySaved ? "var(--ok-soft)" : "var(--accent-soft)"}
          stroke={keySaved ? "var(--ok)" : "var(--accent)"}
          strokeWidth="1.5"
        />
        <text x="142" y="103" fontSize="14">
          🗝️
        </text>
        <text
          x="162"
          y="98"
          fontSize="9.5"
          fontWeight="700"
          fill={keySaved ? "var(--ok-ink)" : "var(--accent-ink)"}
        >
          Your Recovery Key
        </text>
        <text
          x="162"
          y="109"
          fontSize="7.8"
          fill={keySaved ? "var(--ok-ink)" : "var(--muted-foreground)"}
        >
          Unlocks account &amp; backups
        </text>
      </svg>

      {/* Two concise 1-line pills */}
      <div className="mt-3 grid gap-2 sm:grid-cols-2">
        <div className="flex items-start gap-2 rounded-xl border border-border/70 bg-background/75 px-3 py-2">
          <KeyRound className="mt-0.5 size-3.5 shrink-0 text-primary" />
          <p className="text-xs leading-snug text-muted-foreground">
            <span className="font-semibold text-foreground">Avoid getting locked out</span> — lets you back in if you lose your devices.
          </p>
        </div>
        <div className="flex items-start gap-2 rounded-xl border border-border/70 bg-background/75 px-3 py-2">
          <Lock className="mt-0.5 size-3.5 shrink-0 text-primary" />
          <p className="text-xs leading-snug text-muted-foreground">
            <span className="font-semibold text-foreground">Automatic daily backups</span> — encrypted copies save quietly so cloud folders can&apos;t read them.
          </p>
        </div>
      </div>
    </div>
  );
}

const CONFETTI_PIECES = [
  { tx: "-44px", ty: "-34px", rot: "-140deg", color: "var(--accent)", delay: "0ms" },
  { tx: "48px", ty: "-30px", rot: "160deg", color: "#e3aa32", delay: "30ms" },
  { tx: "-28px", ty: "-50px", rot: "-95deg", color: "#399d68", delay: "60ms" },
  { tx: "28px", ty: "-52px", rot: "110deg", color: "#4388d1", delay: "40ms" },
  { tx: "-58px", ty: "-6px", rot: "-190deg", color: "#d4674a", delay: "80ms" },
  { tx: "60px", ty: "-8px", rot: "185deg", color: "#8459ab", delay: "70ms" },
  { tx: "-12px", ty: "-58px", rot: "-60deg", color: "#4eba7e", delay: "20ms" },
  { tx: "14px", ty: "-56px", rot: "75deg", color: "#e38637", delay: "50ms" },
];

export function CelebrationBurst({ className }: { className?: string }) {
  return (
    <span
      aria-hidden="true"
      className={cn("pointer-events-none absolute inset-0 flex items-center justify-center overflow-visible", className)}
    >
      {CONFETTI_PIECES.map((p, idx) => (
        <span
          key={idx}
          className="hs-anim-confetti absolute size-2 rounded-xs"
          style={
            {
              backgroundColor: p.color,
              animationDelay: p.delay,
              "--tx": p.tx,
              "--ty": p.ty,
              "--rot": p.rot,
            } as CSSProperties
          }
        />
      ))}
    </span>
  );
}

export function WifiListeningPill({ label = "Listening on Home Wi-Fi…" }: { label?: string }) {
  return (
    <span className="inline-flex items-center gap-1.5 rounded-full border border-primary/25 bg-accent/70 px-2.5 py-1 text-xs font-medium text-accent-foreground">
      <span className="relative flex size-2">
        <span className="absolute inline-flex size-full animate-ping rounded-full bg-primary opacity-75 motion-reduce:hidden" />
        <span className="relative inline-flex size-2 rounded-full bg-primary" />
      </span>
      <Wifi className="size-3" />
      {label}
    </span>
  );
}

export function BackupCloudIcon({ name }: { name: string }) {
  const lower = name.toLowerCase();
  if (lower.includes("icloud") || lower.includes("dropbox") || lower.includes("drive") || lower.includes("onedrive")) {
    return <Cloud className="size-4 text-primary" />;
  }
  return <ShieldCheck className="size-4 text-primary" />;
}

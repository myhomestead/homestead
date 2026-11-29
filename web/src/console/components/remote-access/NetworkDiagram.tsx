import { useState, type CSSProperties } from "react";
import {
  AlertTriangle,
  Lock,
  Pause,
  Play,
  ShieldCheck,
  Wifi,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { AccessGoalId, DiagramVariant, LanHttpsMode } from "./types";

interface NetworkDiagramProps {
  variant: DiagramVariant;
  previewUrl?: string;
  lanMode?: LanHttpsMode;
  compact?: boolean;
  className?: string;
}

export function NetworkDiagram({
  variant,
  previewUrl,
  lanMode = "self_signed",
  compact = false,
  className,
}: NetworkDiagramProps) {
  const [paused, setPaused] = useState(false);

  const isEdge = variant === "cloudflare";
  const isLocal = variant === "home_local" || variant === "lan_https";

  const statusPill = (() => {
    if (variant === "home_local") {
      return {
        icon: Wifi,
        text: "Local Wi-Fi only",
        tone: "neutral" as const,
      };
    }
    if (variant === "lan_https") {
      return {
        icon: ShieldCheck,
        text: "100% stays inside home Wi-Fi",
        tone: "ok" as const,
      };
    }
    if (variant === "tailscale") {
      return {
        icon: Lock,
        text: "End-to-end encrypted · Private family mesh",
        tone: "ok" as const,
      };
    }
    if (variant === "cloudflare") {
      return {
        icon: AlertTriangle,
        text: "Edge-decrypted · Cloudflare can see traffic",
        tone: "warn" as const,
      };
    }
    return {
      icon: Lock,
      text: "End-to-end encrypted · Relay sees scrambled bytes only",
      tone: "ok" as const,
    };
  })();

  const StatusIcon = statusPill.icon;

  return (
    <div
      data-paused={paused ? "true" : "false"}
      className={cn(
        "overflow-hidden rounded-xl border border-border bg-card shadow-2xs",
        className,
      )}
    >
      {/* Diagram header bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/35 px-3.5 py-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <span
            className={cn(
              "inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-xs font-medium",
              statusPill.tone === "ok" && "bg-ok-soft text-ok-ink",
              statusPill.tone === "warn" && "bg-warn-soft text-warn-ink",
              statusPill.tone === "neutral" && "bg-secondary text-secondary-foreground",
            )}
          >
            <StatusIcon className="size-3.5 shrink-0" />
            {statusPill.text}
          </span>
          {previewUrl && (
            <span className="max-w-[260px] truncate rounded-md border border-border bg-card px-2 py-0.5 font-mono text-[11px] text-muted-foreground sm:max-w-xs">
              {previewUrl}
            </span>
          )}
        </div>

        <Button
          type="button"
          variant="ghost"
          size="sm"
          onClick={() => setPaused((p) => !p)}
          className="h-7 gap-1.5 px-2 text-xs text-muted-foreground hover:text-foreground"
        >
          {paused ? <Play className="size-3" /> : <Pause className="size-3" />}
          <span>{paused ? "Play" : "Pause"}</span>
        </Button>
      </div>

      {/* Interactive animated SVG canvas */}
      <div className={cn("relative px-3 py-3 sm:px-5 sm:py-4", compact ? "py-2.5" : "")}>
        <svg
          viewBox="0 0 680 226"
          className="h-auto w-full select-none"
          role="img"
          aria-label={diagramAriaLabel(variant)}
        >
          <defs>
            <pattern id={`hs-dots-${variant}`} width="16" height="16" patternUnits="userSpaceOnUse">
              <circle cx="2" cy="2" r="0.9" fill="var(--border)" opacity="0.65" />
            </pattern>
            <marker
              id={`hs-arrow-ok-${variant}`}
              viewBox="0 0 10 10"
              refX="8"
              refY="5"
              markerWidth="6"
              markerHeight="6"
              orient="auto-start-reverse"
            >
              <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" fill="var(--ok)" />
            </marker>
            <marker
              id={`hs-arrow-muted-${variant}`}
              viewBox="0 0 10 10"
              refX="8"
              refY="5"
              markerWidth="6"
              markerHeight="6"
              orient="auto-start-reverse"
            >
              <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" fill="var(--muted-foreground)" />
            </marker>
            <marker
              id={`hs-arrow-warn-${variant}`}
              viewBox="0 0 10 10"
              refX="8"
              refY="5"
              markerWidth="6"
              markerHeight="6"
              orient="auto-start-reverse"
            >
              <path d="M 1 1.5 L 8.5 5 L 1 8.5 z" fill="var(--warn-ink)" />
            </marker>
          </defs>

          {/* Subtle blueprint dot background */}
          <rect x="0" y="0" width="680" height="226" rx="10" fill={`url(#hs-dots-${variant})`} />

          {isLocal && (
            <HomeWifiSvg
              variant={variant as "home_local" | "lan_https"}
              lanMode={lanMode}
            />
          )}

          {variant === "tailscale" && <TailscaleSvg variant={variant} />}

          {(variant === "shared" || variant === "digitalocean") && (
            <RelayFrontDoorSvg variant={variant} />
          )}

          {isEdge && <CloudflareEdgeSvg variant={variant} />}
        </svg>
      </div>

      {/* Plain-English legend bar */}
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-border bg-muted/20 px-3.5 py-2 text-[11px] text-muted-foreground">
        {isLocal ? (
          <>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-ok" />
              Direct Wi-Fi connection (fast, zero cloud hops)
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-muted-foreground/50" />
              Internet blocked — nothing leaves your home
            </span>
          </>
        ) : variant === "tailscale" ? (
          <>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-ok" />
              Encrypted WireGuard tunnel between your devices
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-primary" />
              No open ports on your home router
            </span>
          </>
        ) : isEdge ? (
          <>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-ok" />
              Browser to Cloudflare (HTTPS)
            </span>
            <span className="inline-flex items-center gap-1.5 text-warn-ink">
              <span className="size-2 rounded-full bg-warn-ink" />
              Decrypted at Cloudflare, then sent over outbound tunnel
            </span>
          </>
        ) : (
          <>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-ok" />
              Unbroken end-to-end encryption (keys stay at home)
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="size-2 rounded-full bg-primary" />
              Outbound dial-out (zero router port forwarding)
            </span>
          </>
        )}
      </div>
    </div>
  );
}

/* =========================================================================
 * Individual Architecture SVG Scenes
 * ========================================================================= */

function PhoneGlyph({ x, y }: { x: number; y: number }) {
  return (
    <g transform={`translate(${x}, ${y})`}>
      <rect x="-10" y="-15" width="20" height="30" rx="4" fill="var(--background)" stroke="var(--foreground)" strokeWidth="1.6" />
      <line x1="-3.5" y1="-11" x2="3.5" y2="-11" stroke="var(--muted-foreground)" strokeWidth="1.4" strokeLinecap="round" />
      <circle cx="0" cy="10.5" r="1.4" fill="var(--muted-foreground)" />
    </g>
  );
}

function HomesteadGlyph({ x, y, accent = "var(--primary)" }: { x: number; y: number; accent?: string }) {
  return (
    <g transform={`translate(${x}, ${y})`}>
      <path
        d="M -14 1 L 0 -12 L 14 1 V 13 H -14 Z"
        fill="var(--accent-surface)"
        stroke={accent}
        strokeWidth="1.8"
        strokeLinejoin="round"
      />
      <rect x="-4" y="3" width="8" height="10" rx="1.5" fill={accent} />
    </g>
  );
}

function CloudGlyph({ x, y, stroke = "var(--muted-foreground)", fill = "var(--muted)" }: { x: number; y: number; stroke?: string; fill?: string }) {
  return (
    <g transform={`translate(${x}, ${y})`}>
      <path
        d="M -13 8 H 13 C 17 8 20 5 20 1 C 20 -3 17 -6 13 -6 C 12 -11 7 -15 1 -15 C -6 -15 -11 -10 -12 -4 C -16 -3 -19 0 -19 4 C -19 7 -16 8 -13 8 Z"
        fill={fill}
        stroke={stroke}
        strokeWidth="1.6"
        strokeLinejoin="round"
      />
    </g>
  );
}

function ServerGlyph({ x, y, stroke = "var(--primary)" }: { x: number; y: number; stroke?: string }) {
  return (
    <g transform={`translate(${x}, ${y})`}>
      <rect x="-14" y="-13" width="28" height="11" rx="2.5" fill="var(--background)" stroke={stroke} strokeWidth="1.6" />
      <rect x="-14" y="2" width="28" height="11" rx="2.5" fill="var(--background)" stroke={stroke} strokeWidth="1.6" />
      <circle cx="-8" cy="-7.5" r="1.5" fill={stroke} />
      <circle cx="-8" cy="7.5" r="1.5" fill={stroke} />
      <line x1="-2" y1="-7.5" x2="9" y2="-7.5" stroke="var(--muted-foreground)" strokeWidth="1.4" strokeLinecap="round" />
      <line x1="-2" y1="7.5" x2="9" y2="7.5" stroke="var(--muted-foreground)" strokeWidth="1.4" strokeLinecap="round" />
    </g>
  );
}

function LockBadge({ x, y, open = false }: { x: number; y: number; open?: boolean }) {
  const fill = open ? "var(--warn-soft)" : "var(--ok-soft)";
  const stroke = open ? "var(--warn-ink)" : "var(--ok)";
  return (
    <g transform={`translate(${x}, ${y})`}>
      <circle cx="0" cy="0" r="11" fill={fill} stroke={stroke} strokeWidth="1.4" />
      {open ? (
        <g transform="translate(0, 1)">
          <path d="M -3.5 -2 V -4.5 C -3.5 -6.5 -1.8 -8 0.2 -8 C 2 -8 3.3 -7 3.7 -5.5" fill="none" stroke={stroke} strokeWidth="1.5" strokeLinecap="round" />
          <rect x="-4.5" y="-2" width="9" height="6.8" rx="1.5" fill={stroke} />
        </g>
      ) : (
        <g transform="translate(0, 1)">
          <path d="M -3.2 -2 V -4.5 C -3.2 -6.4 -1.8 -7.8 0 -7.8 C 1.8 -7.8 3.2 -6.4 3.2 -4.5 V -2" fill="none" stroke={stroke} strokeWidth="1.5" strokeLinecap="round" />
          <rect x="-4.5" y="-2" width="9" height="6.8" rx="1.5" fill={stroke} />
        </g>
      )}
    </g>
  );
}

function HomeWifiSvg({ variant, lanMode }: { variant: "home_local" | "lan_https"; lanMode: LanHttpsMode }) {
  const isHttps = variant === "lan_https";
  const lineColor = isHttps ? "var(--ok)" : "var(--primary)";
  const certNote =
    !isHttps
      ? "Plain HTTP · 6-digit phone pairing code"
      : lanMode === "cloudflare"
        ? "DNS points to local Wi-Fi IP · Let's Encrypt cert"
        : lanMode === "dns_helper"
          ? "Wildcard LAN DNS helper · Private key stays home"
          : "Local Homestead CA · 100% offline";

  return (
    <g>
      {/* Home Wi-Fi boundary */}
      <rect
        x="18"
        y="20"
        width="474"
        height="186"
        rx="16"
        fill="var(--accent-surface)"
        fillOpacity="0.34"
        stroke="var(--primary)"
        strokeOpacity="0.45"
        strokeWidth="1.5"
        strokeDasharray="6 5"
      />
      <rect x="32" y="10" width="122" height="20" rx="10" fill="var(--card)" stroke="var(--primary)" strokeOpacity="0.4" strokeWidth="1" />
      <text x="93" y="23.5" textAnchor="middle" fontSize="10" fontWeight="600" fill="var(--accent-surface-foreground)" letterSpacing="0.04em">
        YOUR HOME WI-FI
      </text>

      {/* Phone node */}
      <g transform="translate(42, 62)">
        <rect width="128" height="92" rx="13" fill="var(--card)" stroke="var(--border)" strokeWidth="1.4" />
        <PhoneGlyph x={64} y={32} />
        <text x="64" y="64" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Your phone
        </text>
        <text x="64" y="79" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          Same Wi-Fi
        </text>
      </g>

      {/* Direct connection line */}
      <line x1="170" y1="108" x2="338" y2="108" stroke="var(--border)" strokeWidth="4" strokeLinecap="round" />
      <line
        x1="170"
        y1="108"
        x2="338"
        y2="108"
        stroke={lineColor}
        strokeWidth="2.4"
        className="hs-diagram-flow"
      />

      {/* Animated traveling encrypted packets */}
      <g className="hs-diagram-packet" style={{ "--hs-travel": "148px" } as CSSProperties}>
        <circle cx="180" cy="108" r="5" fill={lineColor} />
      </g>
      <g className="hs-diagram-packet-return" style={{ "--hs-return": "-148px" } as CSSProperties}>
        <circle cx="328" cy="108" r="4.5" fill="var(--primary)" />
      </g>

      {/* Center protocol badge */}
      <g transform="translate(254, 74)">
        <rect
          x="-54"
          y="-13"
          width="108"
          height="24"
          rx="12"
          fill={isHttps ? "var(--ok-soft)" : "var(--card)"}
          stroke={isHttps ? "var(--ok)" : "var(--border)"}
          strokeWidth="1.2"
        />
        <text
          x="0"
          y="2.5"
          textAnchor="middle"
          fontSize="10.5"
          fontWeight="600"
          fill={isHttps ? "var(--ok-ink)" : "var(--foreground)"}
        >
          {isHttps ? "🔒 Local HTTPS" : "Local Wi-Fi"}
        </text>
      </g>

      {/* Feature pills below link */}
      <text x="254" y="136" textAnchor="middle" fontSize="10" fontWeight="500" fill="var(--muted-foreground)">
        {isHttps ? "Face ID passkeys · Installable PWAs" : "Works immediately · No setup"}
      </text>
      <text x="254" y="186" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
        {certNote}
      </text>

      {/* Homestead computer node */}
      <g transform="translate(338, 62)">
        <rect
          x="-4"
          y="-4"
          width="138"
          height="100"
          rx="16"
          fill="none"
          stroke={lineColor}
          strokeWidth="1.5"
          className="hs-diagram-beacon"
        />
        <rect width="130" height="92" rx="13" fill="var(--card)" stroke={lineColor} strokeWidth="1.6" />
        <HomesteadGlyph x={65} y={32} accent={lineColor} />
        <text x="65" y="64" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Your Homestead
        </text>
        <text x="65" y="79" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          At home
        </text>
      </g>

      {/* Barrier line separating internet */}
      <line x1="510" y1="36" x2="510" y2="190" stroke="var(--border)" strokeWidth="1.5" strokeDasharray="3 4" />
      <circle cx="510" cy="108" r="11" fill="var(--card)" stroke="var(--border)" strokeWidth="1.4" />
      <path d="M 506 104 L 514 112 M 514 104 L 506 112" stroke="var(--muted-foreground)" strokeWidth="1.8" strokeLinecap="round" />

      {/* Outside Internet node (muted) */}
      <g transform="translate(534, 66)" opacity="0.72">
        <rect width="126" height="84" rx="13" fill="var(--muted)" fillOpacity="0.55" stroke="var(--border)" strokeWidth="1.3" strokeDasharray="4 3" />
        <CloudGlyph x={63} y={30} />
        <text x="63" y="57" textAnchor="middle" fontSize="11.5" fontWeight="600" fill="var(--muted-foreground)">
          The Internet
        </text>
        <text x="63" y="72" textAnchor="middle" fontSize="9.5" fill="var(--muted-foreground)">
          0 bytes sent here
        </text>
      </g>
    </g>
  );
}

function TailscaleSvg({ variant }: { variant: string }) {
  return (
    <g>
      {/* Left: Family phone away from home */}
      <g transform="translate(22, 58)">
        <rect width="136" height="94" rx="13" fill="var(--card)" stroke="var(--border)" strokeWidth="1.4" />
        <PhoneGlyph x={68} y={32} />
        <text x="68" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Family phone
        </text>
        <text x="68" y="80" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          Away from home
        </text>
      </g>

      {/* Center: Private Tailscale Mesh */}
      <g transform="translate(216, 36)">
        <rect
          width="238"
          height="136"
          rx="16"
          fill="var(--ok-soft)"
          fillOpacity="0.55"
          stroke="var(--ok)"
          strokeOpacity="0.55"
          strokeWidth="1.5"
          strokeDasharray="6 4"
        />
        <rect x="44" y="-10" width="150" height="20" rx="10" fill="var(--card)" stroke="var(--ok)" strokeOpacity="0.5" strokeWidth="1" />
        <text x="119" y="3.5" textAnchor="middle" fontSize="9.5" fontWeight="700" fill="var(--ok-ink)" letterSpacing="0.04em">
          PRIVATE TAILSCALE MESH
        </text>
        <LockBadge x={119} y={50} />
        <text x="119" y="86" textAnchor="middle" fontSize="11.5" fontWeight="600" fill="var(--foreground)">
          Direct encrypted bridge
        </text>
        <text x="119" y="102" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          Only your family&apos;s signed-in devices
        </text>
        <text x="119" y="120" textAnchor="middle" fontSize="9.5" fontWeight="500" fill="var(--ok-ink)">
          Invisible to the public internet
        </text>
      </g>

      {/* Left-to-Mesh & Mesh-to-Home animated lines */}
      <line x1="158" y1="105" x2="216" y2="105" stroke="var(--ok)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-ok-${variant})`} />
      <line x1="454" y1="105" x2="512" y2="105" stroke="var(--ok)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-ok-${variant})`} />

      {/* Synchronized encrypted packets entering and exiting the private mesh */}
      <g className="hs-diagram-packet" style={{ "--hs-travel": "48px" } as CSSProperties}>
        <circle cx="164" cy="105" r="4.5" fill="var(--ok)" />
      </g>
      <g className="hs-diagram-packet-delayed" style={{ "--hs-travel": "48px" } as CSSProperties}>
        <circle cx="460" cy="105" r="4.5" fill="var(--ok)" />
      </g>

      {/* Right: Your Home boundary + Homestead */}
      <rect
        x="496"
        y="24"
        width="164"
        height="156"
        rx="16"
        fill="var(--accent-surface)"
        fillOpacity="0.3"
        stroke="var(--primary)"
        strokeOpacity="0.4"
        strokeWidth="1.4"
        strokeDasharray="5 4"
      />
      <text x="578" y="42" textAnchor="middle" fontSize="9.5" fontWeight="600" fill="var(--accent-surface-foreground)" letterSpacing="0.04em">
        YOUR HOME
      </text>

      <g transform="translate(512, 58)">
        <rect
          x="-4"
          y="-4"
          width="140"
          height="102"
          rx="16"
          fill="none"
          stroke="var(--ok)"
          strokeWidth="1.5"
          className="hs-diagram-beacon"
        />
        <rect width="132" height="94" rx="13" fill="var(--card)" stroke="var(--ok)" strokeWidth="1.6" />
        <HomesteadGlyph x={66} y={32} accent="var(--ok)" />
        <text x="66" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Your Homestead
        </text>
        <text x="66" y="80" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          No open ports
        </text>
      </g>

      {/* Bottom informational note */}
      <rect x="148" y="191" width="384" height="23" rx="11.5" fill="var(--card)" stroke="var(--border)" strokeWidth="1" />
      <text x="340" y="206" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
        Public guests without Tailscale can&apos;t open links · No domain name needed
      </text>
    </g>
  );
}

function RelayFrontDoorSvg({ variant }: { variant: "shared" | "digitalocean" }) {
  const isDO = variant === "digitalocean";

  return (
    <g>
      {/* Left: Family & guests anywhere */}
      <g transform="translate(20, 52)">
        <rect width="138" height="94" rx="13" fill="var(--card)" stroke="var(--border)" strokeWidth="1.4" />
        <PhoneGlyph x={69} y={32} />
        <text x="69" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Family &amp; guests
        </text>
        <text x="69" y="80" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          Any browser, anywhere
        </text>
      </g>

      {/* Continuous encrypted tunnel background */}
      <line x1="158" y1="99" x2="512" y2="99" stroke="var(--ok-soft)" strokeWidth="8" strokeLinecap="round" />
      <line x1="158" y1="99" x2="250" y2="99" stroke="var(--ok)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-ok-${variant})`} />
      <line x1="430" y1="99" x2="512" y2="99" stroke="var(--ok)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-ok-${variant})`} />

      {/* Center: Relay server (cannot read!) */}
      <g transform="translate(250, 40)">
        <rect width="180" height="118" rx="15" fill="var(--card)" stroke="var(--border)" strokeWidth="1.5" />
        <ServerGlyph x={90} y={29} stroke="var(--primary)" />
        <text x="90" y="59" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          {isDO ? "Your $4/mo server" : "Friend's front door"}
        </text>
        <text x="90" y="74" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          {isDO ? "DigitalOcean · CAA locked" : "Shared relay · Free"}
        </text>
        <rect x="18" y="85" width="144" height="22" rx="11" fill="var(--ok-soft)" stroke="var(--ok)" strokeOpacity="0.45" strokeWidth="1" />
        <text x="90" y="99.5" textAnchor="middle" fontSize="10" fontWeight="600" fill="var(--ok-ink)">
          🔒 Sealed — can&apos;t read
        </text>
      </g>

      {/* Animated sealed encrypted packets entering & leaving relay unchanged (green -> green) */}
      <g className="hs-diagram-packet" style={{ "--hs-travel": "78px" } as CSSProperties}>
        <circle cx="164" cy="99" r="4.6" fill="var(--ok)" />
      </g>
      <g className="hs-diagram-packet-delayed" style={{ "--hs-travel": "68px" } as CSSProperties}>
        <circle cx="436" cy="99" r="4.6" fill="var(--ok)" />
      </g>

      {/* Right: Home boundary + Homestead holding the keys */}
      <rect
        x="496"
        y="22"
        width="166"
        height="148"
        rx="16"
        fill="var(--accent-surface)"
        fillOpacity="0.3"
        stroke="var(--primary)"
        strokeOpacity="0.42"
        strokeWidth="1.4"
        strokeDasharray="5 4"
      />
      <text x="579" y="39" textAnchor="middle" fontSize="9.5" fontWeight="600" fill="var(--accent-surface-foreground)" letterSpacing="0.04em">
        YOUR HOME
      </text>

      <g transform="translate(512, 52)">
        <rect
          x="-4"
          y="-4"
          width="142"
          height="102"
          rx="16"
          fill="none"
          stroke="var(--ok)"
          strokeWidth="1.5"
          className="hs-diagram-beacon"
        />
        <rect width="134" height="94" rx="13" fill="var(--card)" stroke="var(--ok)" strokeWidth="1.6" />
        <HomesteadGlyph x={67} y={32} accent="var(--ok)" />
        <text x="67" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Your Homestead
        </text>
        <text x="67" y="80" textAnchor="middle" fontSize="10" fontWeight="500" fill="var(--ok-ink)">
          Holds TLS keys
        </text>
      </g>

      {/* Outbound dial-out return arc */}
      <path
        d="M 579 146 C 579 198, 340 198, 340 162"
        fill="none"
        stroke="var(--primary)"
        strokeWidth="1.8"
        className="hs-diagram-flow-reverse"
        markerEnd={`url(#hs-arrow-muted-${variant})`}
      />
      <rect x="343" y="185" width="234" height="22" rx="11" fill="var(--card)" stroke="var(--border)" strokeWidth="1" />
      <text x="460" y="199.5" textAnchor="middle" fontSize="9.8" fontWeight="500" fill="var(--muted-foreground)">
        ← Homestead dials out (no router ports open)
      </text>
    </g>
  );
}

function CloudflareEdgeSvg({ variant }: { variant: string }) {
  return (
    <g>
      {/* Left: Family & guests anywhere */}
      <g transform="translate(20, 52)">
        <rect width="138" height="94" rx="13" fill="var(--card)" stroke="var(--border)" strokeWidth="1.4" />
        <PhoneGlyph x={69} y={32} />
        <text x="69" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Family &amp; guests
        </text>
        <text x="69" y="80" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          Any browser, anywhere
        </text>
      </g>

      {/* Segment 1: Browser to Cloudflare (green HTTPS) */}
      <line x1="158" y1="99" x2="242" y2="99" stroke="var(--ok)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-ok-${variant})`} />
      <text x="200" y="88" textAnchor="middle" fontSize="9.5" fontWeight="600" fill="var(--ok-ink)">
        HTTPS
      </text>

      {/* Segment 2: Cloudflare to Homestead (amber tunnel — re-encrypted after inspection) */}
      <line x1="438" y1="99" x2="512" y2="99" stroke="var(--warn-ink)" strokeWidth="2.4" className="hs-diagram-flow" markerEnd={`url(#hs-arrow-warn-${variant})`} />
      <text x="475" y="88" textAnchor="middle" fontSize="9.5" fontWeight="600" fill="var(--warn-ink)">
        Tunnel
      </text>

      {/* Animated packets: green before Cloudflare, amber after */}
      <g className="hs-diagram-packet" style={{ "--hs-travel": "76px" } as CSSProperties}>
        <circle cx="164" cy="99" r="4.5" fill="var(--ok)" />
      </g>
      <g className="hs-diagram-packet-delayed" style={{ "--hs-travel": "68px" } as CSSProperties}>
        <circle cx="442" cy="99" r="4.5" fill="var(--warn-ink)" />
      </g>

      {/* Center: Cloudflare Edge (amber highlight showing TLS termination) */}
      <g transform="translate(242, 36)">
        <rect
          width="196"
          height="126"
          rx="15"
          fill="var(--warn-soft)"
          fillOpacity="0.6"
          stroke="var(--warn-ink)"
          strokeOpacity="0.55"
          strokeWidth="1.6"
        />
        <CloudGlyph x={74} y={32} stroke="var(--warn-ink)" fill="var(--card)" />
        <LockBadge x={118} y={30} open />
        <text x="98" y="65" textAnchor="middle" fontSize="12" fontWeight="700" fill="var(--foreground)">
          Cloudflare Edge
        </text>
        <text x="98" y="81" textAnchor="middle" fontSize="10" fill="var(--warn-ink)" fontWeight="600">
          Decrypts &amp; re-encrypts here
        </text>
        <rect x="16" y="92" width="164" height="22" rx="11" fill="var(--card)" stroke="var(--warn-ink)" strokeOpacity="0.4" strokeWidth="1" />
        <text x="98" y="106.5" textAnchor="middle" fontSize="9.8" fontWeight="600" fill="var(--warn-ink)">
          Cloudflare can read traffic
        </text>
      </g>

      {/* Right: Home boundary + Homestead */}
      <rect
        x="496"
        y="22"
        width="166"
        height="148"
        rx="16"
        fill="var(--accent-surface)"
        fillOpacity="0.3"
        stroke="var(--primary)"
        strokeOpacity="0.42"
        strokeWidth="1.4"
        strokeDasharray="5 4"
      />
      <text x="579" y="39" textAnchor="middle" fontSize="9.5" fontWeight="600" fill="var(--accent-surface-foreground)" letterSpacing="0.04em">
        YOUR HOME
      </text>

      <g transform="translate(512, 52)">
        <rect width="134" height="94" rx="13" fill="var(--card)" stroke="var(--border)" strokeWidth="1.6" />
        <HomesteadGlyph x={67} y={32} accent="var(--primary)" />
        <text x="67" y="65" textAnchor="middle" fontSize="12" fontWeight="600" fill="var(--foreground)">
          Your Homestead
        </text>
        <text x="67" y="80" textAnchor="middle" fontSize="10" fill="var(--muted-foreground)">
          cloudflared tunnel
        </text>
      </g>

      {/* Outbound dial-out return arc */}
      <path
        d="M 579 146 C 579 198, 340 198, 340 165"
        fill="none"
        stroke="var(--muted-foreground)"
        strokeWidth="1.7"
        className="hs-diagram-flow-reverse"
        markerEnd={`url(#hs-arrow-muted-${variant})`}
      />
      <rect x="343" y="185" width="234" height="22" rx="11" fill="var(--card)" stroke="var(--border)" strokeWidth="1" />
      <text x="460" y="199.5" textAnchor="middle" fontSize="9.8" fontWeight="500" fill="var(--muted-foreground)">
        ← Homestead dials out (no router ports open)
      </text>
    </g>
  );
}

function diagramAriaLabel(variant: DiagramVariant): string {
  switch (variant) {
    case "home_local":
      return "Architecture diagram showing your phone connecting directly to your Homestead over home Wi-Fi, with the internet separated.";
    case "lan_https":
      return "Architecture diagram showing encrypted local HTTPS between your phone and your Homestead inside your home Wi-Fi, with zero traffic leaving home.";
    case "tailscale":
      return "Architecture diagram showing a family phone away from home connecting to your Homestead through a private end-to-end encrypted Tailscale mesh without opening router ports.";
    case "shared":
      return "Architecture diagram showing family and guests connecting through a friend's relay to your Homestead, with unbroken end-to-end encryption where your Homestead holds the TLS keys and dials out.";
    case "digitalocean":
      return "Architecture diagram showing family and guests connecting through your own DigitalOcean relay server to your Homestead, with unbroken end-to-end encryption and outbound dial-out.";
    case "cloudflare":
      return "Architecture diagram showing family and guests connecting to Cloudflare Edge where traffic is decrypted and re-encrypted before crossing an outbound tunnel to your Homestead.";
  }
}

/* =========================================================================
 * Compact Visual Thumbnails for the 3 Consolidated Destination Cards
 * ========================================================================= */

export function GoalMiniIllustration({ goal }: { goal: AccessGoalId }) {
  return (
    <div className="w-full overflow-hidden rounded-lg border border-border/80 bg-muted/30 px-2.5 py-2">
      <svg viewBox="0 0 240 62" className="h-[54px] w-full" aria-hidden="true">
        {goal === "home" && (
          <g>
            <rect
              x="8"
              y="6"
              width="162"
              height="50"
              rx="10"
              fill="var(--accent-surface)"
              fillOpacity="0.4"
              stroke="var(--primary)"
              strokeOpacity="0.45"
              strokeDasharray="4 3"
            />
            <rect x="20" y="16" width="38" height="30" rx="6" fill="var(--card)" stroke="var(--border)" />
            <rect x="33" y="21" width="12" height="20" rx="2.5" fill="none" stroke="var(--foreground)" strokeWidth="1.3" />
            <line x1="58" y1="31" x2="114" y2="31" stroke="var(--ok)" strokeWidth="2" strokeDasharray="4 4" />
            <circle cx="86" cy="31" r="7" fill="var(--ok-soft)" stroke="var(--ok)" strokeWidth="1.2" />
            <rect x="83.5" y="29.5" width="5" height="4.2" rx="1" fill="var(--ok)" />
            <rect x="114" y="16" width="44" height="30" rx="6" fill="var(--card)" stroke="var(--ok)" strokeWidth="1.3" />
            <path d="M 129 31 L 136 24 L 143 31 V 38 H 129 Z" fill="var(--accent-surface)" stroke="var(--ok)" strokeWidth="1.3" />
            <line x1="180" y1="12" x2="180" y2="50" stroke="var(--border)" strokeDasharray="2 3" />
            <g opacity="0.55">
              <rect x="190" y="18" width="42" height="26" rx="6" fill="var(--muted)" stroke="var(--border)" strokeDasharray="3 2" />
              <text x="211" y="34" textAnchor="middle" fontSize="8" fill="var(--muted-foreground)">
                Web
              </text>
            </g>
          </g>
        )}

        {goal === "tailscale" && (
          <g>
            <rect x="10" y="16" width="42" height="30" rx="6" fill="var(--card)" stroke="var(--border)" />
            <rect x="25" y="21" width="12" height="20" rx="2.5" fill="none" stroke="var(--foreground)" strokeWidth="1.3" />
            <line x1="52" y1="31" x2="80" y2="31" stroke="var(--ok)" strokeWidth="2" strokeDasharray="4 3" />
            <rect x="80" y="11" width="80" height="40" rx="10" fill="var(--ok-soft)" stroke="var(--ok)" strokeOpacity="0.55" strokeDasharray="4 3" />
            <text x="120" y="29" textAnchor="middle" fontSize="8.5" fontWeight="700" fill="var(--ok-ink)">
              Tailnet
            </text>
            <text x="120" y="41" textAnchor="middle" fontSize="7.5" fill="var(--ok-ink)">
              Private mesh
            </text>
            <line x1="160" y1="31" x2="186" y2="31" stroke="var(--ok)" strokeWidth="2" strokeDasharray="4 3" />
            <rect x="186" y="16" width="44" height="30" rx="6" fill="var(--card)" stroke="var(--ok)" strokeWidth="1.3" />
            <path d="M 201 31 L 208 24 L 215 31 V 38 H 201 Z" fill="var(--accent-surface)" stroke="var(--ok)" strokeWidth="1.3" />
          </g>
        )}

        {goal === "front_door" && (
          <g>
            <rect x="10" y="14" width="44" height="32" rx="6" fill="var(--card)" stroke="var(--border)" />
            <circle cx="32" cy="26" r="6" fill="none" stroke="var(--foreground)" strokeWidth="1.2" />
            <text x="32" y="41" textAnchor="middle" fontSize="7" fill="var(--muted-foreground)">
              Anyone
            </text>
            <line x1="54" y1="30" x2="88" y2="30" stroke="var(--ok)" strokeWidth="2" strokeDasharray="4 3" />
            <rect x="88" y="12" width="64" height="36" rx="8" fill="var(--card)" stroke="var(--primary)" strokeWidth="1.3" />
            <text x="120" y="28" textAnchor="middle" fontSize="8.5" fontWeight="700" fill="var(--foreground)">
              Front door
            </text>
            <text x="120" y="40" textAnchor="middle" fontSize="7.5" fill="var(--ok-ink)">
              HTTPS
            </text>
            <line x1="152" y1="30" x2="186" y2="30" stroke="var(--ok)" strokeWidth="2" strokeDasharray="4 3" />
            <rect x="186" y="14" width="44" height="32" rx="6" fill="var(--card)" stroke="var(--ok)" strokeWidth="1.3" />
            <path d="M 201 29 L 208 22 L 215 29 V 36 H 201 Z" fill="var(--accent-surface)" stroke="var(--ok)" strokeWidth="1.3" />
            <path d="M 208 46 C 208 57, 120 57, 120 49" fill="none" stroke="var(--primary)" strokeWidth="1.2" strokeDasharray="3 2" />
          </g>
        )}
      </svg>
    </div>
  );
}

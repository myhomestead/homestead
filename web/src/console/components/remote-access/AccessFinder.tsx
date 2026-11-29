import { useState } from "react";
import { ArrowRight, Check, Compass, HelpCircle, Sparkles, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import type { AccessGoalId, FrontDoorProviderId } from "./types";

export interface FinderRecommendation {
  goal: AccessGoalId;
  provider?: FrontDoorProviderId;
  title: string;
  reason: string;
}

interface AccessFinderProps {
  tailscaleRunning?: boolean;
  onSelectRecommendation: (goal: AccessGoalId, provider?: FrontDoorProviderId) => void;
}

export function AccessFinder({ tailscaleRunning, onSelectRecommendation }: AccessFinderProps) {
  const [open, setOpen] = useState(false);
  const [audience, setAudience] = useState<"home" | "family" | "guests" | null>(null);
  const [have, setHave] = useState<"nothing" | "friend_link" | "domain_private" | "domain_free" | null>(null);

  const recommendation: FinderRecommendation | null = (() => {
    if (audience === "home") {
      return {
        goal: "home",
        title: "At home on Wi-Fi (Home Wi-Fi HTTPS)",
        reason:
          "Keeps 100% of your household data strictly inside your home network while unlocking Face ID passkeys and installable apps.",
      };
    }
    if (audience === "family") {
      return {
        goal: "tailscale",
        title: "Private for family (Tailscale)",
        reason: tailscaleRunning
          ? "Tailscale is already running on this computer! Turn it on in one click for free private HTTPS—no domain or public address needed."
          : "Free, encrypted, and invisible to strangers. Just install the free Tailscale app on your family's devices—no domain name needed.",
      };
    }
    if (audience === "guests") {
      if (have === "friend_link") {
        return {
          goal: "front_door",
          provider: "shared",
          title: "Front door · Use a friend's link",
          reason:
            "Free, end-to-end encrypted, and ready in seconds—just paste the homestead-relay:// link your friend shared.",
        };
      }
      if (have === "domain_private") {
        return {
          goal: "front_door",
          provider: "digitalocean",
          title: "Front door · Your own server (~$4/mo)",
          reason:
            "Gives family and guests a public HTTPS link while keeping full end-to-end encryption—nobody in between can read your photos or data.",
        };
      }
      if (have === "domain_free") {
        return {
          goal: "front_door",
          provider: "cloudflare",
          title: "Front door · Cloudflare Tunnel (Free)",
          reason:
            "Free public HTTPS with no server to rent, as long as you're comfortable with Cloudflare being able to see traffic passing through.",
        };
      }
      if (have === "nothing") {
        return {
          goal: "tailscale",
          title: "Start with Tailscale (Free, no domain)",
          reason:
            "Public front doors need either a friend's link or a domain name you own. Tailscale gives your family free away-from-home access right now—and you can add a front door later.",
        };
      }
    }
    return null;
  })();

  if (!open) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border bg-card/80 px-4 py-3">
        <div className="flex items-center gap-2.5 text-sm">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-accent text-accent-foreground">
            <Compass className="size-4" />
          </div>
          <div>
            <span className="font-medium text-foreground">Not sure which option fits your home?</span>
            <span className="ml-1.5 hidden text-muted-foreground sm:inline">
              Answer 1–2 quick questions to get a tailored pick.
            </span>
          </div>
        </div>
        <Button type="button" variant="outline" size="sm" onClick={() => setOpen(true)} className="gap-1.5">
          <HelpCircle className="size-3.5" />
          Help me choose
        </Button>
      </div>
    );
  }

  return (
    <div className="hs-panel-enter space-y-4 rounded-xl border border-primary/30 bg-card p-4 shadow-2xs sm:p-5">
      <div className="flex items-start justify-between gap-2">
        <div className="flex items-center gap-2">
          <Sparkles className="size-4 text-primary" />
          <h3 className="text-sm font-semibold text-foreground">Quick guide: find your best fit</h3>
        </div>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-7 w-7 p-0 text-muted-foreground"
          onClick={() => {
            setOpen(false);
            setAudience(null);
            setHave(null);
          }}
          aria-label="Close helper"
        >
          <X className="size-4" />
        </Button>
      </div>

      {/* Question 1 */}
      <div className="space-y-2">
        <p className="text-xs font-medium text-muted-foreground">
          1. Who needs to reach your Homestead?
        </p>
        <div className="grid gap-2 sm:grid-cols-3">
          {(
            [
              {
                id: "home",
                label: "Only at home",
                sub: "Phones & computers on our Wi-Fi",
              },
              {
                id: "family",
                label: "Family away from home",
                sub: "Just our household devices",
              },
              {
                id: "guests",
                label: "Family + invited guests",
                sub: "Open invite links in any browser",
              },
            ] as const
          ).map((opt) => (
            <button
              key={opt.id}
              type="button"
              onClick={() => {
                setAudience(opt.id);
                if (opt.id !== "guests") setHave(null);
              }}
              className={cn(
                "flex flex-col items-start gap-0.5 rounded-lg border px-3 py-2.5 text-left text-xs transition-colors",
                audience === opt.id
                  ? "border-primary bg-accent/60 text-foreground"
                  : "border-border bg-background hover:border-primary/40 hover:bg-muted/40",
              )}
            >
              <span className="font-semibold text-foreground">{opt.label}</span>
              <span className="text-muted-foreground">{opt.sub}</span>
            </button>
          ))}
        </div>
      </div>

      {/* Question 2 (only when guests selected) */}
      {audience === "guests" && (
        <div className="hs-panel-enter space-y-2">
          <p className="text-xs font-medium text-muted-foreground">
            2. What do you have (or prefer) for hosting the front door?
          </p>
          <div className="grid gap-2 sm:grid-cols-2">
            {(
              [
                {
                  id: "friend_link",
                  label: "I have a friend's front door link",
                  sub: "Free · End-to-end encrypted",
                },
                {
                  id: "domain_private",
                  label: "I own a domain & want maximum privacy",
                  sub: "~$4/mo server · Nobody can read traffic",
                },
                {
                  id: "domain_free",
                  label: "I have a Cloudflare domain & want free",
                  sub: "Free · Cloudflare sees traffic",
                },
                {
                  id: "nothing",
                  label: "I don't have a domain or friend's link yet",
                  sub: "Keep it free & simple for now",
                },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                onClick={() => setHave(opt.id)}
                className={cn(
                  "flex flex-col items-start gap-0.5 rounded-lg border px-3 py-2.5 text-left text-xs transition-colors",
                  have === opt.id
                    ? "border-primary bg-accent/60 text-foreground"
                    : "border-border bg-background hover:border-primary/40 hover:bg-muted/40",
                )}
              >
                <span className="font-semibold text-foreground">{opt.label}</span>
                <span className="text-muted-foreground">{opt.sub}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* Recommendation */}
      {recommendation && (
        <div className="hs-panel-enter flex flex-col justify-between gap-3 rounded-lg border border-ok/35 bg-ok-soft/50 p-3.5 sm:flex-row sm:items-center">
          <div className="space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <Badge variant="default" className="gap-1">
                <Check className="size-3" />
                Recommended
              </Badge>
              <strong className="text-sm text-foreground">{recommendation.title}</strong>
            </div>
            <p className="text-xs text-muted-foreground">{recommendation.reason}</p>
          </div>
          <Button
            type="button"
            size="sm"
            className="shrink-0 gap-1.5"
            onClick={() => {
              onSelectRecommendation(recommendation.goal, recommendation.provider);
              setOpen(false);
            }}
          >
            Explore this option
            <ArrowRight className="size-3.5" />
          </Button>
        </div>
      )}
    </div>
  );
}

export function ComparisonMatrix({
  onPick,
}: {
  onPick: (goal: AccessGoalId, provider?: FrontDoorProviderId) => void;
}) {
  const rows: Array<{
    goal: AccessGoalId;
    provider?: FrontDoorProviderId;
    name: string;
    group: string;
    away: string;
    guests: string;
    privacy: string;
    privacyTone: "ok" | "warn";
    cost: string;
    needs: string;
  }> = [
    {
      goal: "home",
      name: "Home Wi-Fi HTTPS",
      group: "At home",
      away: "No",
      guests: "On Wi-Fi",
      privacy: "100% stays home",
      privacyTone: "ok",
      cost: "Free",
      needs: "Nothing (or domain)",
    },
    {
      goal: "tailscale",
      name: "Tailscale",
      group: "Family only",
      away: "Yes",
      guests: "No",
      privacy: "End-to-end encrypted",
      privacyTone: "ok",
      cost: "Free",
      needs: "Tailscale app",
    },
    {
      goal: "front_door",
      provider: "shared",
      name: "Shared front door",
      group: "Front door",
      away: "Yes",
      guests: "Yes",
      privacy: "End-to-end encrypted",
      privacyTone: "ok",
      cost: "Free",
      needs: "Friend's link",
    },
    {
      goal: "front_door",
      provider: "digitalocean",
      name: "Your own server",
      group: "Front door",
      away: "Yes",
      guests: "Yes",
      privacy: "End-to-end encrypted",
      privacyTone: "ok",
      cost: "~$4/mo",
      needs: "Domain + DigitalOcean",
    },
    {
      goal: "front_door",
      provider: "cloudflare",
      name: "Cloudflare Tunnel",
      group: "Front door",
      away: "Yes",
      guests: "Yes",
      privacy: "Cloudflare sees traffic",
      privacyTone: "warn",
      cost: "Free",
      needs: "Cloudflare domain",
    },
  ];

  return (
    <div className="overflow-x-auto rounded-xl border border-border bg-card">
      <table className="w-full min-w-[600px] border-collapse text-left text-xs">
        <thead>
          <tr className="border-b border-border bg-muted/40 text-muted-foreground">
            <th className="px-3.5 py-2.5 font-medium">Option</th>
            <th className="px-3 py-2.5 font-medium">Away from home</th>
            <th className="px-3 py-2.5 font-medium">Guest links</th>
            <th className="px-3 py-2.5 font-medium">Privacy</th>
            <th className="px-3 py-2.5 font-medium">Cost</th>
            <th className="px-3 py-2.5 font-medium">Needs</th>
            <th className="px-3.5 py-2.5 text-right font-medium" />
          </tr>
        </thead>
        <tbody className="divide-y divide-border">
          {rows.map((r) => (
            <tr key={r.name} className="transition-colors hover:bg-muted/25">
              <td className="px-3.5 py-2.5">
                <div className="font-medium text-foreground">{r.name}</div>
                <div className="text-[11px] text-muted-foreground">{r.group}</div>
              </td>
              <td className="px-3 py-2.5 text-foreground">{r.away}</td>
              <td className="px-3 py-2.5 text-foreground">{r.guests}</td>
              <td className="px-3 py-2.5">
                <span
                  className={cn(
                    "inline-flex rounded-full px-2 py-0.5 text-[11px] font-medium",
                    r.privacyTone === "ok"
                      ? "bg-ok-soft text-ok-ink"
                      : "bg-warn-soft text-warn-ink",
                  )}
                >
                  {r.privacy}
                </span>
              </td>
              <td className="px-3 py-2.5 text-foreground">{r.cost}</td>
              <td className="px-3 py-2.5 text-muted-foreground">{r.needs}</td>
              <td className="px-3.5 py-2.5 text-right">
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  className="h-7 px-2.5 text-xs"
                  onClick={() => onPick(r.goal, r.provider)}
                >
                  Choose →
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

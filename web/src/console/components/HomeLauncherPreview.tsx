import { CheckCircle2, ShieldCheck, Smartphone, Sparkles, Wifi } from "lucide-react";
import { cn } from "@/lib/utils";
import { AppIcon } from "./AppIcon";

export interface PreviewAppTile {
  id: string;
  display_name: string;
}

export interface PreviewMember {
  name: string;
  connected?: boolean;
}

interface HomeLauncherPreviewProps {
  homesteadName: string;
  emblem: string;
  accentColor: string;
  installedApps: PreviewAppTile[];
  wishes?: string[];
  members?: PreviewMember[];
  phoneConnected?: boolean;
  connectedDeviceName?: string | null;
  backupReady?: boolean;
  className?: string;
}

export function HomeLauncherPreview({
  homesteadName,
  emblem,
  accentColor,
  installedApps,
  wishes = [],
  members = [],
  phoneConnected = false,
  connectedDeviceName,
  backupReady = false,
  className,
}: HomeLauncherPreviewProps) {
  const displayName = homesteadName.trim() || "Your Homestead";
  const placeholderSlots = Math.max(0, 4 - installedApps.length - Math.min(wishes.length, 2));

  return (
    <div className={cn("flex flex-col items-center", className)}>
      <div className="mb-2.5 flex items-center gap-1.5 text-[11px] font-medium uppercase tracking-wider text-muted-foreground">
        <Smartphone className="size-3.5 text-primary" />
        Live Home Screen Preview
      </div>

      {/* Tactile miniature phone frame */}
      <div className="relative w-full max-w-[276px] rounded-[2.2rem] border-[6px] border-foreground/15 bg-card p-2.5 shadow-lg ring-1 ring-border/80">
        {/* Top notch / speaker pill */}
        <div className="mx-auto mb-2.5 h-1.5 w-16 rounded-full bg-muted-foreground/25" />

        {/* Screen surface */}
        <div className="overflow-hidden rounded-[1.55rem] border border-border/70 bg-background">
          {/* Dynamic tinted Homestead header */}
          <div
            className="px-4 pb-4 pt-3.5 text-white transition-colors duration-300"
            style={{
              background: `linear-gradient(135deg, ${accentColor} 0%, color-mix(in srgb, ${accentColor} 78%, #000) 100%)`,
            }}
          >
            <div className="flex items-center justify-between text-[10px] font-medium text-white/80">
              <span className="inline-flex items-center gap-1">
                <Wifi className="size-3" />
                Home Wi-Fi
              </span>
              {backupReady ? (
                <span className="inline-flex items-center gap-1 rounded-full bg-white/18 px-1.5 py-0.5 text-[9.5px] font-semibold text-white">
                  <ShieldCheck className="size-2.5" />
                  Backed up
                </span>
              ) : (
                <span>Private</span>
              )}
            </div>

            <div className="mt-2.5 flex items-center gap-2.5">
              <span
                key={emblem}
                className="hs-anim-pop flex size-10 shrink-0 items-center justify-center rounded-xl bg-white/18 text-xl shadow-xs backdrop-blur-xs"
              >
                {emblem}
              </span>
              <div className="min-w-0">
                <div className="truncate text-sm font-semibold leading-tight tracking-tight text-white">
                  {displayName}
                </div>
                <div className="mt-0.5 text-[11px] text-white/80">
                  {installedApps.length === 0
                    ? "Ready for your apps"
                    : `${installedApps.length} ${installedApps.length === 1 ? "app" : "apps"} ready`}
                </div>
              </div>
            </div>
          </div>

          {/* App launcher grid */}
          <div className="space-y-3 p-3.5">
            <div className="grid grid-cols-3 gap-2.5">
              {installedApps.slice(0, 6).map((app) => (
                <div
                  key={app.id}
                  className="hs-anim-pop flex flex-col items-center gap-1 text-center"
                >
                  <AppIcon app={app} size="sm" className="size-11 rounded-[24%]" />
                  <span className="w-full truncate text-[10px] font-medium text-foreground">
                    {app.display_name}
                  </span>
                </div>
              ))}

              {wishes.slice(0, 2).map((wish, idx) => (
                <div
                  key={`wish-${idx}-${wish}`}
                  className="hs-anim-pop flex flex-col items-center gap-1 text-center"
                >
                  <span className="flex size-11 items-center justify-center rounded-[24%] border border-dashed border-primary/50 bg-accent/60 text-primary">
                    <Sparkles className="size-4" />
                  </span>
                  <span className="w-full truncate text-[10px] font-medium text-primary">
                    {wish}
                  </span>
                </div>
              ))}

              {Array.from({ length: placeholderSlots }).map((_, i) => (
                <div key={`slot-${i}`} className="flex flex-col items-center gap-1">
                  <span className="size-11 rounded-[24%] border border-dashed border-border bg-muted/45" />
                  <span className="h-2 w-9 rounded-full bg-muted/70" />
                </div>
              ))}
            </div>

            {/* Connected phone / family strip */}
            <div className="rounded-xl border border-border/70 bg-card/90 p-2.5">
              <div className="flex items-center justify-between">
                <span className="text-[10px] font-semibold uppercase tracking-wider text-muted-foreground">
                  Household
                </span>
                {phoneConnected && (
                  <span className="hs-anim-pop inline-flex items-center gap-1 rounded-full bg-ok-soft px-2 py-0.5 text-[10px] font-semibold text-ok-ink">
                    <CheckCircle2 className="size-2.5" />
                    Connected
                  </span>
                )}
              </div>

              <div className="mt-2 flex flex-wrap gap-1.5">
                {members.length > 0 ? (
                  members.map((m, idx) => (
                    <span
                      key={`${m.name}-${idx}`}
                      className={cn(
                        "hs-anim-pop inline-flex items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] font-medium",
                        m.connected
                          ? "border-ok/40 bg-ok-soft text-ok-ink"
                          : "border-border bg-background text-foreground",
                      )}
                    >
                      <span
                        className={cn(
                          "size-1.5 rounded-full",
                          m.connected ? "bg-ok" : "bg-primary/60",
                        )}
                      />
                      {m.name}
                    </span>
                  ))
                ) : (
                  <span className="text-[11px] text-muted-foreground">
                    Your name appears here as you type
                  </span>
                )}
              </div>

              {phoneConnected && connectedDeviceName && (
                <p className="mt-1.5 truncate text-[10.5px] text-ok-ink">
                  {connectedDeviceName} is live on your Homestead
                </p>
              )}
            </div>
          </div>
        </div>
      </div>

      <p className="mt-2.5 max-w-[260px] text-center text-xs text-muted-foreground">
        Updates live as you personalize your home, add apps, and connect phones.
      </p>
    </div>
  );
}

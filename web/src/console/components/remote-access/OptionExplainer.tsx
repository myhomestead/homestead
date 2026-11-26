import {
  AlertTriangle,
  CheckCircle2,
  Coins,
  Info,
  Lock,
  ShieldCheck,
  Users,
  Wrench,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { NetworkDiagram } from "./NetworkDiagram";
import { OPTION_DETAILS, type DiagramVariant, type LanHttpsMode } from "./types";

interface OptionExplainerProps {
  variant: DiagramVariant;
  previewUrl?: string;
  lanMode?: LanHttpsMode;
}

export function OptionExplainer({ variant, previewUrl, lanMode }: OptionExplainerProps) {
  const info = OPTION_DETAILS[variant];
  const isWarn = info.privacyLevel === "edge";

  return (
    <div className="hs-panel-enter space-y-4">
      {/* Live animated architecture diagram */}
      <NetworkDiagram variant={variant} previewUrl={previewUrl} lanMode={lanMode} />

      {/* At-a-glance facts strip */}
      <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
        <div className="rounded-lg border border-border bg-card p-3">
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Users className="size-3.5 text-primary" />
            Who can connect
          </div>
          <p className="mt-1 text-xs font-medium text-foreground">{info.whoCanConnect}</p>
        </div>

        <div
          className={cn(
            "rounded-lg border p-3",
            isWarn
              ? "border-warn-ink/30 bg-warn-soft/45"
              : "border-ok/30 bg-ok-soft/35",
          )}
        >
          <div
            className={cn(
              "flex items-center gap-1.5 text-[11px] font-medium",
              isWarn ? "text-warn-ink" : "text-ok-ink",
            )}
          >
            {isWarn ? (
              <AlertTriangle className="size-3.5" />
            ) : info.privacyLevel === "local" ? (
              <ShieldCheck className="size-3.5" />
            ) : (
              <Lock className="size-3.5" />
            )}
            Privacy
          </div>
          <p
            className={cn(
              "mt-1 text-xs font-semibold",
              isWarn ? "text-warn-ink" : "text-ok-ink",
            )}
          >
            {info.privacyLabel}
          </p>
        </div>

        <div className="rounded-lg border border-border bg-card p-3">
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Coins className="size-3.5 text-primary" />
            Cost
          </div>
          <p className="mt-1 text-xs font-medium text-foreground">{info.cost}</p>
        </div>

        <div className="rounded-lg border border-border bg-card p-3">
          <div className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground">
            <Wrench className="size-3.5 text-primary" />
            What you&apos;ll need
          </div>
          <p className="mt-1 text-xs font-medium text-foreground">{info.requirements.join(" · ")}</p>
        </div>
      </div>

      {/* How it works + Good to know */}
      <div className="grid gap-3 md:grid-cols-2">
        <div className="rounded-xl border border-border bg-muted/25 p-3.5">
          <h4 className="mb-2 flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide text-muted-foreground">
            <CheckCircle2 className="size-3.5 text-primary" />
            How this works
          </h4>
          <ul className="space-y-1.5 text-xs leading-relaxed text-foreground/90">
            {info.howItWorks.map((item, i) => (
              <li key={i} className="flex items-start gap-2">
                <span className="mt-1.5 size-1.5 shrink-0 rounded-full bg-primary/70" />
                <span>{item}</span>
              </li>
            ))}
          </ul>
        </div>

        <div
          className={cn(
            "rounded-xl border p-3.5",
            isWarn
              ? "border-warn-ink/30 bg-warn-soft/35"
              : "border-border bg-muted/25",
          )}
        >
          <h4
            className={cn(
              "mb-2 flex items-center gap-1.5 text-xs font-semibold uppercase tracking-wide",
              isWarn ? "text-warn-ink" : "text-muted-foreground",
            )}
          >
            {isWarn ? (
              <AlertTriangle className="size-3.5" />
            ) : (
              <Info className="size-3.5 text-primary" />
            )}
            Good to know
          </h4>
          <ul className="space-y-1.5 text-xs leading-relaxed text-foreground/90">
            {info.goodToKnow.map((item, i) => (
              <li key={i} className="flex items-start gap-2">
                <span
                  className={cn(
                    "mt-1.5 size-1.5 shrink-0 rounded-full",
                    isWarn ? "bg-warn-ink" : "bg-muted-foreground/60",
                  )}
                />
                <span>{item}</span>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </div>
  );
}

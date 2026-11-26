import type { ReactNode } from "react";
import { cn } from "@/lib/utils";
import { SpotArtwork, type ArtworkVariant } from "./HomesteadArtwork";

interface EmptyStateProps {
  /** Preferred custom editorial spot artwork. */
  artwork?: ArtworkVariant;
  /** Optional custom icon/visual fallback. */
  icon?: ReactNode;
  title: string;
  detail?: string;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({
  artwork,
  icon,
  title,
  detail,
  action,
  className,
}: EmptyStateProps) {
  return (
    <div
      className={cn(
        "flex flex-col items-center justify-center rounded-2xl border border-border/80 bg-card/75 px-6 py-11 text-center",
        className,
      )}
    >
      <div className="mb-3 flex items-center justify-center">
        {artwork ? (
          <SpotArtwork variant={artwork} />
        ) : icon ? (
          <div className="flex size-12 items-center justify-center rounded-2xl bg-accent text-2xl">
            {icon}
          </div>
        ) : (
          <SpotArtwork variant="home" />
        )}
      </div>
      <h3 className="text-base font-semibold tracking-tight text-foreground">{title}</h3>
      {detail && (
        <p className="mt-1.5 max-w-[44ch] text-sm leading-relaxed text-muted-foreground">
          {detail}
        </p>
      )}
      {action && (
        <div className="mt-5 flex flex-wrap items-center justify-center gap-2.5">{action}</div>
      )}
    </div>
  );
}

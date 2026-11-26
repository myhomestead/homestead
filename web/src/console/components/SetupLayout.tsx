import type { ReactNode } from "react";
import { cn } from "@/lib/utils";

const STEPS = [
  { n: 1, label: "Name" },
  { n: 2, label: "Apps" },
  { n: 3, label: "Phone" },
] as const;

interface SetupLayoutProps {
  /** Active step in the 3-step onboarding flow, or null for standalone sub-views (restore, backups, AI). */
  step: 1 | 2 | 3 | null;
  /** Allow clicking step 2 or 3 when already past step 1. */
  onSelectStep?: (step: 2 | 3) => void;
  /** Optional subtle action in the top-right corner (e.g. Skip to Home). */
  topRight?: ReactNode;
  /** Household emblem displayed above the heading. */
  emblem?: ReactNode;
  /** Optional click handler on the emblem (e.g. toggle customization on step 1). */
  onEmblemClick?: () => void;
  emblemAriaLabel?: string;
  title: string;
  subtitle?: string;
  /** Quiet links or notes rendered cleanly below the main sheet. */
  footer?: ReactNode;
  children: ReactNode;
}

export function SetupLayout({
  step,
  onSelectStep,
  topRight,
  emblem,
  onEmblemClick,
  emblemAriaLabel,
  title,
  subtitle,
  footer,
  children,
}: SetupLayoutProps) {
  return (
    <div className="hs-setup-canvas relative flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-6 sm:px-6 sm:py-8">
      <div className="w-full max-w-[480px] space-y-5">
        {/* Minimal top bar: 3-segment progress hairline + quiet action */}
        {(step !== null || topRight) && (
          <header className="space-y-2.5">
            <div className="flex items-center justify-between gap-3">
              {step !== null ? (
                <div
                  className="text-[13px] font-medium text-muted-foreground tabular-nums"
                  aria-live="polite"
                >
                  Step {step} of {STEPS.length}
                </div>
              ) : (
                <div />
              )}
              {topRight && <div className="shrink-0">{topRight}</div>}
            </div>

            {step !== null && (
              <nav aria-label="Setup progress" className="grid grid-cols-3 gap-2">
                {STEPS.map((item) => {
                  const active = item.n === step;
                  const done = item.n < step;
                  const clickable = Boolean(onSelectStep && item.n >= 2 && step >= 2 && item.n !== step);
                  const bar = (
                    <span
                      className={cn(
                        "block h-1 w-full rounded-full transition-[background-color,opacity] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                        active || done ? "bg-primary" : "bg-border",
                        done && "opacity-65",
                      )}
                    />
                  );

                  if (clickable && (item.n === 2 || item.n === 3)) {
                    const target = item.n;
                    return (
                      <button
                        key={item.n}
                        type="button"
                        onClick={() => onSelectStep?.(target)}
                        className="group space-y-1.5 text-left focus-visible:outline-none"
                      >
                        {bar}
                        <span className="block text-[13px] text-muted-foreground transition-colors duration-150 group-hover:text-foreground">
                          {item.label}
                        </span>
                      </button>
                    );
                  }

                  return (
                    <div
                      key={item.n}
                      aria-current={active ? "step" : undefined}
                      className="space-y-1.5"
                    >
                      {bar}
                      <span
                        className={cn(
                          "block text-[13px] transition-colors duration-150",
                          active
                            ? "font-medium text-foreground"
                            : "text-muted-foreground",
                        )}
                      >
                        {item.label}
                      </span>
                    </div>
                  );
                })}
              </nav>
            )}
          </header>
        )}

        {/* Primary elevated sheet — single calm surface, zero nested card cages */}
        <section className="hs-panel-enter rounded-2xl border border-border/80 bg-card p-6 shadow-[0_1px_2px_rgba(16,24,20,0.04),0_12px_32px_-12px_rgba(16,24,20,0.08)] sm:p-7">
          <div className="space-y-3">
            {emblem &&
              (onEmblemClick ? (
                <button
                  type="button"
                  onClick={onEmblemClick}
                  aria-label={emblemAriaLabel || "Customize emblem and color"}
                  className="inline-flex size-11 items-center justify-center rounded-2xl border border-primary/20 bg-accent text-2xl transition-[transform,border-color,background-color] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-[1.03] hover:border-primary/40 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  {emblem}
                </button>
              ) : (
                <div className="inline-flex size-11 items-center justify-center rounded-2xl border border-primary/20 bg-accent text-2xl">
                  {emblem}
                </div>
              ))}

            <div className="space-y-1.5">
              <h1 className="text-[1.75rem] leading-[1.15] font-semibold tracking-[-0.03em] text-foreground sm:text-[2rem]">
                {title}
              </h1>
              {subtitle && (
                <p className="max-w-[52ch] text-[15px] leading-[1.5] text-muted-foreground">
                  {subtitle}
                </p>
              )}
            </div>
          </div>

          <div className="mt-5">{children}</div>
        </section>

        {footer && (
          <footer className="flex flex-col items-center justify-center gap-y-1.5 text-center text-[13px] text-muted-foreground sm:flex-row sm:flex-wrap sm:gap-x-3">
            {footer}
          </footer>
        )}
      </div>
    </div>
  );
}

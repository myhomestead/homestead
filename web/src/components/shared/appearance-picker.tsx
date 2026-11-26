import { Check, Monitor, Moon, Sun } from "lucide-react";
import {
  ACCENT_PALETTE,
  EMBLEM_OPTIONS,
  getColorScheme,
  setColorScheme,
  type ColorSchemeMode,
  type HomesteadSummary,
} from "@/lib/theme";
import { cn } from "@/lib/utils";

interface AppearancePickerProps {
  emblem: string;
  accent: string;
  homestead?: HomesteadSummary | null;
  showThemeMode?: boolean;
  onChange: (next: { emblem: string; accent: string }) => void;
}

export function AppearancePicker({
  emblem,
  accent,
  homestead,
  showThemeMode = false,
  onChange,
}: AppearancePickerProps) {
  const currentScheme = getColorScheme();

  const handleScheme = (mode: ColorSchemeMode) => {
    setColorScheme(mode, { ...homestead, emblem, accent_color: accent });
  };

  return (
    <div className="space-y-5">
      <div className="space-y-2">
        <span className="block text-sm font-medium text-foreground">Icon</span>
        <div className="flex flex-wrap gap-2" role="radiogroup" aria-label="Homestead icon">
          {EMBLEM_OPTIONS.map((emoji) => {
            const active = emblem === emoji;
            return (
              <button
                key={emoji}
                type="button"
                role="radio"
                aria-label={`Emblem ${emoji}`}
                aria-checked={active}
                onClick={() => onChange({ emblem: emoji, accent })}
                className={cn(
                  "flex size-10 items-center justify-center rounded-xl text-xl transition-[background-color,box-shadow,transform] duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-[1.04]",
                  active ? "bg-accent ring-2 ring-primary" : "bg-muted/60 hover:bg-muted",
                )}
              >
                {emoji}
              </button>
            );
          })}
        </div>
      </div>

      <div className="space-y-2">
        <span className="block text-sm font-medium text-foreground">Accent color</span>
        <div className="flex flex-wrap items-center gap-3" role="radiogroup" aria-label="Accent color">
          {ACCENT_PALETTE.map((preset) => {
            const active = accent.toLowerCase() === preset.hex;
            return (
              <button
                key={preset.id}
                type="button"
                role="radio"
                aria-label={preset.label}
                aria-checked={active}
                title={preset.label}
                onClick={() => onChange({ emblem, accent: preset.hex })}
                className={cn(
                  "flex size-8 items-center justify-center rounded-full text-white transition-[transform,box-shadow] duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
                  active && "ring-2 ring-foreground/80 ring-offset-2 ring-offset-card",
                )}
                style={{ backgroundColor: preset.hex }}
              >
                {active && <Check className="size-4 stroke-[2.75]" />}
              </button>
            );
          })}
        </div>
      </div>

      {showThemeMode && (
        <div className="space-y-2">
          <span className="block text-sm font-medium text-foreground">Theme</span>
          <div
            role="radiogroup"
            aria-label="Color mode"
            className="inline-flex rounded-xl border border-border bg-muted/50 p-1"
          >
            {(
              [
                { id: "system", label: "Auto", icon: Monitor },
                { id: "light", label: "Light", icon: Sun },
                { id: "dark", label: "Dark", icon: Moon },
              ] as const
            ).map(({ id, label, icon: Icon }) => {
              const active = currentScheme === id;
              return (
                <button
                  key={id}
                  type="button"
                  role="radio"
                  aria-checked={active}
                  onClick={() => handleScheme(id)}
                  className={cn(
                    "inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-[13px] font-medium transition-[background-color,color,box-shadow] duration-150",
                    active
                      ? "bg-card text-foreground shadow-2xs"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <Icon className="size-3.5" />
                  {label}
                </button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

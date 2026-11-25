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
import { Label } from "@/components/ui/label";
import { Button } from "@/components/ui/button";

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
    <div className="space-y-4">
      <div className="space-y-2">
        <Label className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
          Emblem
        </Label>
        <div className="flex flex-wrap gap-2">
          {EMBLEM_OPTIONS.map((emoji) => {
            const active = emblem === emoji;
            return (
              <button
                key={emoji}
                type="button"
                aria-label={`Emblem ${emoji}`}
                aria-pressed={active}
                onClick={() => onChange({ emblem: emoji, accent })}
                className={cn(
                  "flex size-10 items-center justify-center rounded-lg border text-xl transition-all hover:bg-muted",
                  active
                    ? "border-primary bg-accent ring-2 ring-primary/30"
                    : "border-border bg-card",
                )}
              >
                {emoji}
              </button>
            );
          })}
        </div>
      </div>

      <div className="space-y-2">
        <Label className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
          Accent color
        </Label>
        <div className="flex flex-wrap gap-2">
          {ACCENT_PALETTE.map((preset) => {
            const active = accent.toLowerCase() === preset.hex;
            return (
              <button
                key={preset.id}
                type="button"
                aria-label={preset.label}
                aria-pressed={active}
                onClick={() => onChange({ emblem, accent: preset.hex })}
                className={cn(
                  "inline-flex items-center gap-2 rounded-lg border px-3 py-1.5 text-xs font-medium transition-all",
                  active
                    ? "border-primary bg-accent text-accent-foreground ring-2 ring-primary/25"
                    : "border-border bg-card text-foreground hover:bg-muted",
                )}
              >
                <span
                  className="flex size-4 items-center justify-center rounded-full text-white"
                  style={{ backgroundColor: preset.hex }}
                >
                  {active && <Check className="size-2.5 stroke-[3]" />}
                </span>
                {preset.label}
              </button>
            );
          })}
        </div>
      </div>

      {showThemeMode && (
        <div className="space-y-2">
          <Label className="text-xs font-medium uppercase tracking-wider text-muted-foreground">
            Color mode
          </Label>
          <div className="inline-flex rounded-lg border border-border bg-muted/60 p-1">
            {(
              [
                { id: "system", label: "System", icon: Monitor },
                { id: "light", label: "Light", icon: Sun },
                { id: "dark", label: "Dark", icon: Moon },
              ] as const
            ).map(({ id, label, icon: Icon }) => {
              const active = currentScheme === id;
              return (
                <Button
                  key={id}
                  type="button"
                  size="sm"
                  variant={active ? "secondary" : "ghost"}
                  onClick={() => handleScheme(id)}
                  className={cn("h-7 gap-1.5 px-2.5 text-xs", active && "bg-card shadow-xs")}
                >
                  <Icon className="size-3.5" />
                  {label}
                </Button>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}

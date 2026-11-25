import { useEffect, useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, ArrowRight, Check, RotateCcw, Sparkles, Upload } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { desktopBridge } from "@/lib/desktop-bridge";
import { idFromName } from "@/lib/format";
import {
  ACCENT_PALETTE,
  applyTheme,
  DEFAULT_ACCENT_COLOR,
  DEFAULT_EMBLEM,
  EMBLEM_OPTIONS,
} from "@/lib/theme";
import { cn } from "@/lib/utils";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { HomeTopologyDiagram } from "../components/SetupDiagrams";
import { HomeLauncherPreview } from "../components/HomeLauncherPreview";

interface SetupViewProps {
  setupCode?: string | null;
  localKey?: string | null;
  initialRestore?: boolean;
  onComplete: () => Promise<void>;
}

const STEP_LABELS = ["Make it yours", "Apps", "AI", "Phone", "Safety Net"] as const;

function suggestedHomeName(adminName: string): string {
  const first = adminName.trim().split(/\s+/)[0] || "";
  if (!first) return "Our Homestead";
  return first.endsWith("s") || first.endsWith("S") ? `${first}' Homestead` : `${first}'s Homestead`;
}

export function SetupView({
  setupCode,
  localKey,
  initialRestore = false,
  onComplete,
}: SetupViewProps) {
  const desktopInfo = desktopBridge.initialState();
  const pendingRestoreName = desktopInfo?.pendingRestoreName || null;

  const [mode, setMode] = useState<"setup" | "restore">(
    initialRestore || pendingRestoreName ? "restore" : "setup",
  );
  const [code, setCode] = useState(setupCode || "");
  const [name, setName] = useState(() => desktopInfo?.defaultAdminName || "");
  const [homesteadName, setHomesteadName] = useState("");
  const [homesteadNameTouched, setHomesteadNameTouched] = useState(false);
  const [emblem, setEmblem] = useState<string>(DEFAULT_EMBLEM);
  const [accent, setAccent] = useState<string>(DEFAULT_ACCENT_COLOR);

  const [recoveryKey, setRecoveryKey] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [usePendingDesktopFile, setUsePendingDesktopFile] = useState(Boolean(pendingRestoreName));
  const [dragOver, setDragOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const effectiveHomeName = homesteadNameTouched
    ? homesteadName.trim() || suggestedHomeName(name)
    : suggestedHomeName(name);

  useEffect(() => {
    applyTheme({
      display_name: effectiveHomeName,
      emblem,
      accent_color: accent,
    });
  }, [emblem, accent, effectiveHomeName]);

  const handleSetup = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    const trimmedName = name.trim();
    if (!trimmedName) {
      setError("Enter your name to get started.");
      return;
    }
    setBusy(true);
    try {
      await api("POST", "homestead:setup", {
        setup_code: code.trim(),
        homestead_name: effectiveHomeName,
        emblem,
        accent_color: accent,
        admin_id: idFromName(trimmedName),
        display_name: trimmedName,
        set_cookie: true,
      });
      await api("PATCH", "homestead", {
        display_name: effectiveHomeName,
        emblem,
        accent_color: accent,
      }).catch(() => {});
      try {
        localStorage.setItem("homestead.wizard.done", "0");
        localStorage.setItem("homestead.wizard.step", "2");
      } catch {
        // ignore
      }
      await desktopBridge.notifyStateChanged();
      window.location.hash = "#/welcome?step=apps";
      await onComplete();
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRestore = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    if (!file && !usePendingDesktopFile) {
      setError("Choose or drop a .hsbackup file.");
      return;
    }
    setBusy(true);
    try {
      if (usePendingDesktopFile && !file) {
        await desktopBridge.restorePendingBackup(code.trim(), recoveryKey.trim());
      } else {
        const res = await fetch("/v1/homestead:restore", {
          method: "POST",
          headers: {
            "X-Setup-Code": code.trim(),
            "X-Recovery-Key": recoveryKey.trim(),
            "X-Homestead-Request": "1",
          },
          body: file,
        });
        const body = await res.json();
        if (!res.ok) throw new ApiError(res.status, body);
      }
      if (localKey) {
        await api("POST", "sessions:localSignIn", { key: localKey }).catch(() => {});
      }
      try {
        localStorage.setItem("homestead.wizard.done", "1");
      } catch {
        // ignore
      }
      if (desktopBridge.isDesktop()) {
        await desktopBridge.finishSetup(true);
        return;
      }
      window.location.hash = "#/";
      window.location.reload();
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDrop = (e: DragEvent<HTMLLabelElement>) => {
    e.preventDefault();
    setDragOver(false);
    const dropped = e.dataTransfer.files?.[0];
    if (dropped) {
      setFile(dropped);
      setUsePendingDesktopFile(false);
    }
  };

  return (
    <div className="hs-ambient-stage flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-6 sm:px-6 sm:py-8">
      <div className="w-full max-w-5xl space-y-5">
        {mode === "setup" ? (
          <>
            {/* Unified 5-step stepper */}
            <div className="flex items-center gap-1.5 sm:gap-2" aria-label="Setup steps">
              {STEP_LABELS.map((label, idx) => {
                const stepNum = idx + 1;
                const active = stepNum === 1;
                return (
                  <div
                    key={label}
                    className={cn(
                      "flex flex-1 items-center justify-center gap-1.5 rounded-xl border px-2 py-2 text-xs font-medium",
                      active
                        ? "border-primary bg-accent text-accent-foreground shadow-xs"
                        : "border-border bg-card/60 text-muted-foreground",
                    )}
                  >
                    <span
                      className={cn(
                        "flex size-5 items-center justify-center rounded-full text-[11px] font-semibold",
                        active ? "bg-primary text-primary-foreground" : "bg-muted text-muted-foreground",
                      )}
                    >
                      {stepNum}
                    </span>
                    <span className="hidden sm:inline">{label}</span>
                  </div>
                );
              })}
            </div>

            <div className="hs-anim-step grid items-start gap-7 lg:grid-cols-[minmax(0,1fr)_292px]">
              {/* Left column: Visual topology + personalization form */}
              <div className="space-y-4">
                <div className="space-y-1">
                  <div className="inline-flex items-center gap-1.5 rounded-full border border-primary/25 bg-accent/70 px-3 py-1 text-xs font-medium text-accent-foreground">
                    <Sparkles className="size-3.5 text-primary" />
                    Your family&apos;s private apps, kept at home
                  </div>
                  <h1 className="text-2xl font-semibold tracking-tight text-foreground sm:text-3xl">
                    Make your Homestead yours
                  </h1>
                  <p className="text-sm text-muted-foreground">
                    Everything stays privately on this computer — no cloud accounts or subscriptions.
                  </p>
                </div>

                <HomeTopologyDiagram emblem={emblem} homesteadName={effectiveHomeName} />

                <Card className="border-border/80 shadow-xs">
                  <CardHeader className="sr-only">
                    <CardTitle>Setup</CardTitle>
                    <CardDescription>First-time Homestead setup</CardDescription>
                  </CardHeader>
                  <CardContent className="pt-5">
                    <form onSubmit={handleSetup} className="space-y-4">
                      {!setupCode && (
                        <div className="space-y-1.5">
                          <Label htmlFor="setup-code">Setup code</Label>
                          <Input
                            id="setup-code"
                            value={code}
                            onChange={(e) => setCode(e.target.value)}
                            autoComplete="off"
                            required
                          />
                          <p className="text-xs text-muted-foreground">
                            Shown in the terminal when your Homestead first started.
                          </p>
                        </div>
                      )}

                      <div className="grid gap-3 sm:grid-cols-2">
                        <div className="space-y-1.5">
                          <Label htmlFor="admin-name">Your name</Label>
                          <Input
                            id="admin-name"
                            value={name}
                            onChange={(e) => setName(e.target.value)}
                            placeholder="Alex"
                            required
                            autoFocus
                          />
                        </div>
                        <div className="space-y-1.5">
                          <Label htmlFor="homestead-name">Homestead name</Label>
                          <Input
                            id="homestead-name"
                            value={homesteadNameTouched ? homesteadName : ""}
                            onChange={(e) => {
                              setHomesteadNameTouched(true);
                              setHomesteadName(e.target.value);
                            }}
                            placeholder={suggestedHomeName(name)}
                          />
                        </div>
                      </div>

                      {/* Compact inline Appearance row */}
                      <div className="space-y-3 rounded-xl border border-border/70 bg-muted/35 p-3">
                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-xs font-medium text-muted-foreground">Emblem</span>
                          <div className="flex flex-wrap gap-1.5">
                            {EMBLEM_OPTIONS.map((emoji) => {
                              const active = emblem === emoji;
                              return (
                                <button
                                  key={emoji}
                                  type="button"
                                  aria-label={`Emblem ${emoji}`}
                                  aria-pressed={active}
                                  onClick={() => setEmblem(emoji)}
                                  className={cn(
                                    "flex size-8 items-center justify-center rounded-lg border text-base transition-all",
                                    active
                                      ? "scale-105 border-primary bg-accent ring-2 ring-primary/30"
                                      : "border-border bg-card hover:bg-muted",
                                  )}
                                >
                                  {emoji}
                                </button>
                              );
                            })}
                          </div>
                        </div>

                        <div className="flex flex-wrap items-center justify-between gap-2">
                          <span className="text-xs font-medium text-muted-foreground">Accent color</span>
                          <div className="flex flex-wrap gap-1.5">
                            {ACCENT_PALETTE.map((preset) => {
                              const active = accent.toLowerCase() === preset.hex;
                              return (
                                <button
                                  key={preset.id}
                                  type="button"
                                  title={preset.label}
                                  aria-label={preset.label}
                                  aria-pressed={active}
                                  onClick={() => setAccent(preset.hex)}
                                  className={cn(
                                    "flex size-7 items-center justify-center rounded-full border-2 transition-transform",
                                    active ? "scale-110 border-foreground shadow-xs" : "border-transparent hover:scale-105",
                                  )}
                                  style={{ backgroundColor: preset.hex }}
                                >
                                  {active && <Check className="size-3.5 stroke-[3] text-white" />}
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      </div>

                      {error && (
                        <Alert variant="destructive">
                          <AlertDescription>{error}</AlertDescription>
                        </Alert>
                      )}

                      <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
                        <button
                          type="button"
                          onClick={() => {
                            setError("");
                            setMode("restore");
                          }}
                          className="text-xs font-medium text-muted-foreground underline underline-offset-4 hover:text-foreground"
                        >
                          Moving from another computer? Restore from a backup
                        </button>

                        <Button type="submit" disabled={busy || !name.trim()} className="min-w-[150px]">
                          {busy ? "Setting up…" : (
                            <>
                              Continue
                              <ArrowRight className="ml-1.5 size-4" />
                            </>
                          )}
                        </Button>
                      </div>
                    </form>
                  </CardContent>
                </Card>
              </div>

              {/* Right column: Persistent Live Home Screen Preview */}
              <div className="hidden lg:sticky lg:top-6 lg:block">
                <HomeLauncherPreview
                  homesteadName={effectiveHomeName}
                  emblem={emblem}
                  accentColor={accent}
                  installedApps={[]}
                  members={name.trim() ? [{ name: name.trim() }] : []}
                />
              </div>
            </div>
          </>
        ) : (
          <div className="hs-anim-step mx-auto w-full max-w-md space-y-5">
            <div className="flex flex-col items-center text-center">
              <div className="mb-3 flex size-14 items-center justify-center rounded-2xl bg-primary/12 text-primary shadow-xs">
                <RotateCcw className="size-6" />
              </div>
              <h1 className="text-2xl font-semibold tracking-tight text-foreground">
                Restore a backup
              </h1>
              <p className="mt-1 max-w-md text-sm text-muted-foreground">
                Bring back your household&apos;s data, files, apps, and people from an encrypted backup.
              </p>
            </div>

            <Card>
              <CardHeader className="sr-only">
                <CardTitle>Restore</CardTitle>
                <CardDescription>Restore Homestead from an encrypted backup</CardDescription>
              </CardHeader>
              <CardContent className="pt-6">
                <form onSubmit={handleRestore} className="space-y-4">
                  {!setupCode && (
                    <div className="space-y-1.5">
                      <Label htmlFor="restore-code">Setup code</Label>
                      <Input
                        id="restore-code"
                        value={code}
                        onChange={(e) => setCode(e.target.value)}
                        autoComplete="off"
                        required
                      />
                    </div>
                  )}

                  <div className="space-y-1.5">
                    <Label htmlFor="backup-file">Backup file (.hsbackup)</Label>
                    <label
                      htmlFor="backup-file"
                      onDragOver={(e) => {
                        e.preventDefault();
                        setDragOver(true);
                      }}
                      onDragLeave={() => setDragOver(false)}
                      onDrop={handleDrop}
                      className={`flex cursor-pointer flex-col items-center justify-center gap-1.5 rounded-xl border-2 border-dashed p-5 text-center text-sm transition-colors ${
                        dragOver
                          ? "border-primary bg-primary/10"
                          : "border-border bg-muted/30 hover:border-primary/40"
                      }`}
                    >
                      <Upload className="size-5 text-muted-foreground" />
                      {file ? (
                        <span className="font-medium text-foreground">{file.name}</span>
                      ) : usePendingDesktopFile && pendingRestoreName ? (
                        <span className="font-medium text-foreground">{pendingRestoreName}</span>
                      ) : (
                        <span className="text-muted-foreground">
                          Drop a <code className="font-mono text-xs">.hsbackup</code> file here or click to choose
                        </span>
                      )}
                      <input
                        id="backup-file"
                        type="file"
                        accept=".hsbackup"
                        className="sr-only"
                        onChange={(e) => {
                          const picked = e.target.files?.[0] || null;
                          if (picked) {
                            setFile(picked);
                            setUsePendingDesktopFile(false);
                          }
                        }}
                      />
                    </label>
                  </div>

                  <div className="space-y-1.5">
                    <Label htmlFor="recovery-key">Recovery key</Label>
                    <Input
                      id="recovery-key"
                      value={recoveryKey}
                      onChange={(e) => setRecoveryKey(e.target.value)}
                      autoComplete="off"
                      placeholder="XXXX-XXXX-XXXX-…"
                      className="font-mono"
                      required
                    />
                  </div>

                  {error && (
                    <Alert variant="destructive">
                      <AlertDescription>{error}</AlertDescription>
                    </Alert>
                  )}

                  <div className="flex gap-2">
                    <Button
                      type="button"
                      variant="outline"
                      onClick={() => {
                        setError("");
                        setMode("setup");
                      }}
                    >
                      <ArrowLeft className="mr-1.5 size-4" />
                      Back
                    </Button>
                    <Button type="submit" className="flex-1" disabled={busy}>
                      {busy ? "Restoring…" : "Restore backup"}
                    </Button>
                  </div>
                </form>
              </CardContent>
            </Card>
          </div>
        )}
      </div>
    </div>
  );
}

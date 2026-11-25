import { useEffect, useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, Check, RotateCcw, Upload } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { desktopBridge } from "@/lib/desktop-bridge";
import { idFromName } from "@/lib/format";
import {
  applyTheme,
  DEFAULT_ACCENT_COLOR,
  DEFAULT_EMBLEM,
} from "@/lib/theme";
import { AppearancePicker } from "@/components/shared/appearance-picker";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";

interface SetupViewProps {
  setupCode?: string | null;
  localKey?: string | null;
  initialRestore?: boolean;
  onComplete: () => Promise<void>;
}

const STEP_LABELS = ["Make it yours", "Apps", "AI", "Phone", "Backups"] as const;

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
  const [emblem, setEmblem] = useState(DEFAULT_EMBLEM);
  const [accent, setAccent] = useState(DEFAULT_ACCENT_COLOR);

  const [recoveryKey, setRecoveryKey] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [usePendingDesktopFile, setUsePendingDesktopFile] = useState(Boolean(pendingRestoreName));
  const [dragOver, setDragOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  // Live preview the chosen emblem & accent immediately during setup.
  useEffect(() => {
    applyTheme({
      display_name: homesteadName || "Your Homestead",
      emblem,
      accent_color: accent,
    });
  }, [emblem, accent, homesteadName]);

  const suggestedHomeName = name.trim()
    ? `${name.trim().split(/\s+/)[0]}'s Homestead`
    : "Our Homestead";
  const effectiveHomeName = homesteadNameTouched
    ? homesteadName.trim() || suggestedHomeName
    : suggestedHomeName;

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
    <div className="flex min-h-dvh flex-col items-center justify-center bg-background px-4 py-8 sm:py-10">
      <div className="w-full max-w-xl space-y-5">
        {/* Stepper (only in fresh setup mode) */}
        {mode === "setup" && (
          <div className="flex items-center gap-2" aria-label="Setup steps">
            {STEP_LABELS.map((label, idx) => {
              const stepNum = idx + 1;
              const active = stepNum === 1;
              return (
                <div
                  key={label}
                  className={`flex flex-1 items-center justify-center gap-1.5 rounded-lg border px-2 py-1.5 text-xs font-medium ${
                    active
                      ? "border-primary bg-primary/10 text-primary"
                      : "border-border bg-muted/40 text-muted-foreground"
                  }`}
                >
                  <span className="flex size-4 items-center justify-center rounded-full bg-background text-[10px] font-semibold">
                    {stepNum}
                  </span>
                  <span className="hidden sm:inline">{label}</span>
                </div>
              );
            })}
          </div>
        )}

        <div className="flex flex-col items-center text-center">
          <div
            className="mb-3 flex size-14 items-center justify-center rounded-2xl text-2xl shadow-xs transition-colors"
            style={{ backgroundColor: `${accent}1f`, border: `1px solid ${accent}40` }}
          >
            {mode === "setup" ? emblem : <RotateCcw className="size-6 text-primary" />}
          </div>
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            {mode === "setup" ? "Make your Homestead yours" : "Restore a backup"}
          </h1>
          <p className="mt-1 max-w-md text-sm text-muted-foreground">
            {mode === "setup"
              ? "Everything stays privately on this computer — no cloud accounts or subscriptions."
              : "Bring back your household's data, files, apps, and people from an encrypted backup."}
          </p>
        </div>

        <Card>
          <CardHeader className="sr-only">
            <CardTitle>{mode === "setup" ? "Setup" : "Restore"}</CardTitle>
            <CardDescription>First-time Homestead setup</CardDescription>
          </CardHeader>
          <CardContent className="pt-6">
            {mode === "setup" ? (
              <form onSubmit={handleSetup} className="space-y-5">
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

                <div className="grid gap-4 sm:grid-cols-2">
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
                      placeholder={suggestedHomeName}
                    />
                  </div>
                </div>

                <AppearancePicker
                  emblem={emblem}
                  accent={accent}
                  onChange={({ emblem: e, accent: a }) => {
                    setEmblem(e);
                    setAccent(a);
                  }}
                />

                {/* Live Home Screen preview pill */}
                <div className="flex items-center justify-between rounded-xl border border-border bg-muted/35 px-3.5 py-2.5 text-sm">
                  <span className="flex items-center gap-2 font-semibold text-foreground">
                    <span className="text-lg">{emblem}</span>
                    <span>{effectiveHomeName}</span>
                  </span>
                  <span className="flex items-center gap-1 text-xs text-muted-foreground">
                    <Check className="size-3.5 text-primary" />
                    Live preview
                  </span>
                </div>

                {error && (
                  <Alert variant="destructive">
                    <AlertDescription>{error}</AlertDescription>
                  </Alert>
                )}

                <Button type="submit" className="w-full" disabled={busy || !name.trim()}>
                  {busy ? "Setting up…" : "Continue"}
                </Button>
              </form>
            ) : (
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
            )}
          </CardContent>
        </Card>

        {mode === "setup" && (
          <p className="text-center text-sm text-muted-foreground">
            Moving from another computer?{" "}
            <button
              type="button"
              onClick={() => {
                setError("");
                setMode("restore");
              }}
              className="font-medium text-primary underline underline-offset-4 hover:opacity-80"
            >
              Restore from a backup
            </button>
          </p>
        )}
      </div>
    </div>
  );
}

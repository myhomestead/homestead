import { useEffect, useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, Check, ChevronDown, RotateCcw, Upload } from "lucide-react";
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
import { SetupLayout } from "../components/SetupLayout";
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
  const [customizeOpen, setCustomizeOpen] = useState(false);

  const [recoveryKey, setRecoveryKey] = useState("");
  const [restoreSource, setRestoreSource] = useState<"folder" | "file">(
    pendingRestoreName ? "file" : "folder",
  );
  const [folderPath, setFolderPath] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [usePendingDesktopFile, setUsePendingDesktopFile] = useState(Boolean(pendingRestoreName));
  const [dragOver, setDragOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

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
    if (restoreSource === "folder") {
      if (!folderPath.trim()) {
        setError("Enter the path to your Homestead Backups folder.");
        return;
      }
    } else if (!file && !usePendingDesktopFile) {
      setError("Choose or drop a .hsbackup file.");
      return;
    }
    setBusy(true);
    try {
      if (restoreSource === "folder") {
        const res = await fetch("/v1/homestead:restoreFromFolder", {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "X-Setup-Code": code.trim(),
            "X-Recovery-Key": recoveryKey.trim(),
            "X-Homestead-Request": "1",
          },
          body: JSON.stringify({ folder: folderPath.trim() }),
        });
        const body = await res.json();
        if (!res.ok) throw new ApiError(res.status, body);
      } else if (usePendingDesktopFile && !file) {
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

  if (mode === "restore") {
    return (
      <SetupLayout
        step={null}
        emblem={<RotateCcw className="size-5 text-primary" />}
        title="Restore from a backup"
        subtitle="Bring back your household's apps, files, and people from an encrypted backup."
      >
        <form onSubmit={handleRestore} className="space-y-5">
          {!setupCode && (
            <div className="space-y-1.5">
              <Label htmlFor="restore-code" className="text-sm font-medium">
                Setup code
              </Label>
              <Input
                id="restore-code"
                value={code}
                onChange={(e) => setCode(e.target.value)}
                autoComplete="off"
                className="h-11 text-[15px]"
                required
              />
            </div>
          )}

          <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted p-1">
            <button
              type="button"
              onClick={() => {
                setError("");
                setRestoreSource("folder");
              }}
              className={cn(
                "rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors",
                restoreSource === "folder"
                  ? "bg-card text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              Backup folder
            </button>
            <button
              type="button"
              onClick={() => {
                setError("");
                setRestoreSource("file");
              }}
              className={cn(
                "rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors",
                restoreSource === "file"
                  ? "bg-card text-foreground shadow-xs"
                  : "text-muted-foreground hover:text-foreground",
              )}
            >
              Portable file (.hsbackup)
            </button>
          </div>

          {restoreSource === "folder" ? (
            <div className="space-y-1.5">
              <Label htmlFor="backup-folder-path" className="text-sm font-medium">
                Backup folder path
              </Label>
              <Input
                id="backup-folder-path"
                value={folderPath}
                onChange={(e) => setFolderPath(e.target.value)}
                placeholder="/Volumes/Backup/Homestead Backups"
                autoComplete="off"
                className="h-11 text-[15px]"
                required
              />
              <p className="text-xs text-muted-foreground">
                Restores the latest snapshot and all deduplicated photos directly from disk.
              </p>
            </div>
          ) : (
            <div className="space-y-1.5">
              <Label htmlFor="backup-file" className="text-sm font-medium">
                Portable backup file
              </Label>
              <label
                htmlFor="backup-file"
                onDragOver={(e) => {
                  e.preventDefault();
                  setDragOver(true);
                }}
                onDragLeave={() => setDragOver(false)}
                onDrop={handleDrop}
                className={cn(
                  "flex cursor-pointer flex-col items-center justify-center gap-2 rounded-xl border border-dashed px-4 py-6 text-center text-sm transition-[background-color,border-color] duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                  dragOver
                    ? "border-primary bg-accent/60"
                    : "border-border bg-muted/35 hover:border-primary/45",
                )}
              >
                <Upload className="size-5 text-muted-foreground" />
                {file ? (
                  <span className="font-medium text-foreground">{file.name}</span>
                ) : usePendingDesktopFile && pendingRestoreName ? (
                  <span className="font-medium text-foreground">{pendingRestoreName}</span>
                ) : (
                  <span className="text-muted-foreground">
                    Drop a .hsbackup file here, or click to browse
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
          )}

          <div className="space-y-1.5">
            <Label htmlFor="recovery-key" className="text-sm font-medium">
              Recovery key
            </Label>
            <Input
              id="recovery-key"
              value={recoveryKey}
              onChange={(e) => setRecoveryKey(e.target.value)}
              autoComplete="off"
              placeholder="XXXX-XXXX-XXXX-…"
              className="h-11 font-mono text-sm"
              required
            />
          </div>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex items-center gap-3 pt-1">
            <Button
              type="button"
              variant="ghost"
              onClick={() => {
                setError("");
                setMode("setup");
              }}
            >
              <ArrowLeft className="mr-1.5 size-4" />
              Back
            </Button>
            <Button type="submit" className="h-11 flex-1 text-[15px]" disabled={busy}>
              {busy ? "Restoring…" : "Restore backup"}
            </Button>
          </div>
        </form>
      </SetupLayout>
    );
  }

  return (
    <SetupLayout
      step={1}
      emblem={emblem}
      onEmblemClick={() => setCustomizeOpen((prev) => !prev)}
      emblemAriaLabel="Customize Homestead emblem and color"
      title="Set up your Homestead"
      subtitle="Private family apps on this computer. No cloud accounts needed."
      footer={
        <>
          <span>Moving from another computer?</span>
          <button
            type="button"
            onClick={() => {
              setError("");
              setMode("restore");
            }}
            className="font-medium text-foreground underline decoration-border underline-offset-4 transition-colors duration-150 hover:text-primary hover:decoration-primary"
          >
            Restore from a backup
          </button>
        </>
      }
    >
      <form onSubmit={handleSetup} className="space-y-5">
        {!setupCode && (
          <div className="space-y-1.5">
            <Label htmlFor="setup-code" className="text-sm font-medium">
              Setup code
            </Label>
            <Input
              id="setup-code"
              value={code}
              onChange={(e) => setCode(e.target.value)}
              autoComplete="off"
              className="h-11 text-[15px]"
              required
            />
            <p className="text-[13px] text-muted-foreground">
              Shown in the terminal when your Homestead started.
            </p>
          </div>
        )}

        <div className="space-y-2">
          <Label htmlFor="admin-name" className="text-sm font-medium text-foreground">
            Your first name
          </Label>
          <Input
            id="admin-name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder="Alex"
            className="h-12 text-[15px]"
            required
            autoFocus
          />

          <div className="flex items-center justify-between gap-2 pt-0.5 text-[13px] text-muted-foreground">
            <span className="truncate">
              Calling it <span className="font-medium text-foreground">{effectiveHomeName}</span>
            </span>
            <button
              type="button"
              aria-expanded={customizeOpen}
              onClick={() => setCustomizeOpen((prev) => !prev)}
              className="inline-flex shrink-0 items-center gap-1 font-medium text-primary transition-opacity duration-150 hover:opacity-80"
            >
              <span>Customize</span>
              <ChevronDown
                className={cn(
                  "size-3.5 transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
                  customizeOpen && "rotate-180",
                )}
              />
            </button>
          </div>
        </div>

        {/* Optional personalization — kept out of the way until asked */}
        {customizeOpen && (
          <div className="hs-panel-enter space-y-3.5 border-t border-border/80 pt-3.5">
            <div className="space-y-1.5">
              <Label htmlFor="homestead-name" className="text-sm font-medium">
                Homestead name
              </Label>
              <Input
                id="homestead-name"
                value={homesteadNameTouched ? homesteadName : ""}
                onChange={(e) => {
                  setHomesteadNameTouched(true);
                  setHomesteadName(e.target.value);
                }}
                placeholder={suggestedHomeName}
                className="h-10 text-sm"
              />
            </div>

            <div className="space-y-1.5">
              <span className="block text-sm font-medium text-foreground">Icon</span>
              <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label="Homestead icon">
                {EMBLEM_OPTIONS.map((emoji) => {
                  const active = emblem === emoji;
                  return (
                    <button
                      key={emoji}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      aria-label={`Icon ${emoji}`}
                      onClick={() => setEmblem(emoji)}
                      className={cn(
                        "flex size-9 items-center justify-center rounded-xl text-lg transition-[background-color,box-shadow,transform] duration-150 ease-[cubic-bezier(0.22,1,0.36,1)]",
                        active
                          ? "bg-accent ring-2 ring-primary"
                          : "bg-muted/50 hover:bg-muted",
                      )}
                    >
                      {emoji}
                    </button>
                  );
                })}
              </div>
            </div>

            <div className="space-y-1.5">
              <span className="block text-sm font-medium text-foreground">Color</span>
              <div className="flex flex-wrap items-center gap-2.5" role="radiogroup" aria-label="Accent color">
                {ACCENT_PALETTE.map((preset) => {
                  const active = accent.toLowerCase() === preset.hex;
                  const swatchClass =
                    preset.id === "forest"
                      ? "bg-[#2f6f4e]"
                      : preset.id === "terracotta"
                        ? "bg-[#b85437]"
                        : preset.id === "ocean"
                          ? "bg-[#25638f]"
                          : preset.id === "plum"
                            ? "bg-[#6d458a]"
                            : preset.id === "amber"
                              ? "bg-[#a6631b]"
                              : "bg-[#3f556b]";
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      role="radio"
                      aria-checked={active}
                      aria-label={preset.label}
                      title={preset.label}
                      onClick={() => setAccent(preset.hex)}
                      className={cn(
                        "flex size-7 items-center justify-center rounded-full text-white transition-[transform,box-shadow] duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] hover:scale-105 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2",
                        swatchClass,
                        active && "ring-2 ring-foreground/80 ring-offset-2 ring-offset-card",
                      )}
                    >
                      {active && <Check className="size-3.5 stroke-[2.75]" />}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        )}

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <Button
          type="submit"
          className="h-11 w-full text-[15px] font-medium"
          disabled={busy || !name.trim()}
        >
          {busy ? "Creating your Homestead…" : "Continue"}
        </Button>
      </form>
    </SetupLayout>
  );
}

import { useEffect, useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, Check, ChevronDown, RotateCcw, Upload } from "lucide-react";
import { api, ApiError } from "@/lib/api";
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
import { useHomestead } from "../context/HomesteadContext";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Alert, AlertDescription } from "@/components/ui/alert";

interface SetupViewProps {
  setupCode?: string | null;
  localKey?: string | null;
  initialRestore?: boolean;
  onComplete: () => Promise<void>;
}

const STARTER_APPS = [
  {
    id: "documents",
    name: "Documents",
    summary: "Private vault with search & guest share packets",
    defaultChecked: true,
  },
  {
    id: "grocery-list",
    name: "Grocery List",
    summary: "Shared offline-ready shopping list",
    defaultChecked: true,
  },
  {
    id: "recipes",
    name: "Recipes",
    summary: "Household recipes that push to Grocery List",
    defaultChecked: true,
  },
  {
    id: "receipts",
    name: "Receipts",
    summary: "HSA medical & charitable donation tracker",
    defaultChecked: false,
  },
  {
    id: "people",
    name: "People",
    summary: "Household member profiles & details",
    defaultChecked: false,
  },
];

export function SetupView({
  setupCode,
  localKey,
  initialRestore = false,
  onComplete,
}: SetupViewProps) {
  const { capabilities } = useHomestead();
  const isHomebase = !capabilities.features.apps;
  const [mode, setMode] = useState<"setup" | "restore">(initialRestore ? "restore" : "setup");
  const [suEmail, setSuEmail] = useState("");
  const [suPassword, setSuPassword] = useState("");
  const [suName, setSuName] = useState("");
  const [code, setCode] = useState(setupCode || "");
  const [name, setName] = useState("");
  const [homesteadName, setHomesteadName] = useState("");
  const [homesteadNameTouched, setHomesteadNameTouched] = useState(false);
  const [emblem, setEmblem] = useState(DEFAULT_EMBLEM);
  const [accent, setAccent] = useState(DEFAULT_ACCENT_COLOR);
  const [customizeOpen, setCustomizeOpen] = useState(false);

  const [selectedApps, setSelectedApps] = useState<string[]>(() =>
    STARTER_APPS.filter((a) => a.defaultChecked).map((a) => a.id),
  );
  const [includeSampleData, setIncludeSampleData] = useState(true);
  const [statusNote, setStatusNote] = useState("");

  const [recoveryKey, setRecoveryKey] = useState("");
  const [restoreSource, setRestoreSource] = useState<"folder" | "file">("folder");
  const [folderPath, setFolderPath] = useState("");
  const [file, setFile] = useState<File | null>(null);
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

  const toggleApp = (id: string) => {
    setSelectedApps((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const handleSetup = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    const trimmedName = name.trim();
    if (!trimmedName) {
      setError("Enter your name to get started.");
      return;
    }
    setBusy(true);
    setStatusNote("Creating your Homestead…");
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

      if (selectedApps.length > 0) {
        setStatusNote(
          `Installing ${selectedApps.length} starter ${selectedApps.length === 1 ? "app" : "apps"}…`,
        );
        for (const appId of selectedApps) {
          await api("POST", `registry/${encodeURIComponent(appId)}:install`, {}).catch(() => {});
        }
        if (includeSampleData) {
          setStatusNote("Adding sample items so you can explore…");
          await api("POST", "homestead:seedSampleData", {}).catch(() => {});
        }
      }

      window.location.hash = "#/admin";
      await onComplete();
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
      setStatusNote("");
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
    } else if (!file) {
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
    }
  };

  const handleBootstrapSuperuser = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    setBusy(true);
    try {
      await api("POST", "superusers:bootstrap", {
        setup_code: code.trim() || undefined,
        email: suEmail.trim(),
        password: suPassword,
        display_name: suName.trim() || undefined,
        set_cookie: true,
      });
      await onComplete();
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setBusy(false);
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
                Restores the latest snapshot and all deduplicated files directly from disk.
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
                    if (picked) setFile(picked);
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

  if (isHomebase) {
    return (
      <SetupLayout
        step={null}
        emblem={emblem}
        title="Create superuser account"
        subtitle="Set up your initial operator account to manage collections, users, permissions, and API tokens."
      >
        <form onSubmit={handleBootstrapSuperuser} className="space-y-4">
          {!setupCode && (
            <div className="space-y-1.5">
              <Label htmlFor="hb-setup-code" className="text-sm font-medium">
                Setup code (from terminal output, if required)
              </Label>
              <Input
                id="hb-setup-code"
                value={code}
                onChange={(e) => setCode(e.target.value)}
                autoComplete="off"
                placeholder="Optional if started without a setup code"
                className="h-11 font-mono text-sm"
              />
            </div>
          )}
          <div className="space-y-1.5">
            <Label htmlFor="hb-su-email" className="text-sm font-medium">
              Email
            </Label>
            <Input
              id="hb-su-email"
              type="email"
              required
              autoComplete="email"
              placeholder="admin@example.com"
              value={suEmail}
              onChange={(e) => setSuEmail(e.target.value)}
              className="h-11 text-[15px]"
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="hb-su-name" className="text-sm font-medium">
              Display name (optional)
            </Label>
            <Input
              id="hb-su-name"
              placeholder="Alex"
              value={suName}
              onChange={(e) => setSuName(e.target.value)}
              className="h-11 text-[15px]"
            />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="hb-su-password" className="text-sm font-medium">
              Password (8+ characters)
            </Label>
            <Input
              id="hb-su-password"
              type="password"
              required
              minLength={8}
              autoComplete="new-password"
              value={suPassword}
              onChange={(e) => setSuPassword(e.target.value)}
              className="h-11 text-[15px]"
            />
          </div>
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <Button type="submit" disabled={busy} className="h-11 w-full text-[15px] font-medium">
            {busy ? "Creating account…" : "Create superuser account"}
          </Button>
          <p className="text-center text-xs text-muted-foreground">
            Or bootstrap via CLI:{" "}
            <code className="font-mono">homebase superuser create --email … --password …</code>
          </p>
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
      subtitle="Your private personal backend for household apps. One SQLite vault, zero cloud silos."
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
                        active ? "bg-accent ring-2 ring-primary" : "bg-muted/50 hover:bg-muted",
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
                        active && "ring-2 ring-foreground/80 ring-offset-2 ring-offset-card",
                      )}
                      style={{ backgroundColor: preset.hex }}
                    >
                      {active && <Check className="size-3.5 stroke-[2.75]" />}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        )}

        {/* Starter apps */}
        <div className="space-y-2.5 border-t border-border/80 pt-4">
          <div>
            <span className="block text-sm font-medium text-foreground">Starter apps</span>
            <p className="text-xs text-muted-foreground">
              Install ready-made sandboxed apps to use or remix right away.
            </p>
          </div>
          <div className="space-y-1.5">
            {STARTER_APPS.map((app) => {
              const checked = selectedApps.includes(app.id);
              return (
                <label
                  key={app.id}
                  className={cn(
                    "flex cursor-pointer items-start gap-2.5 rounded-xl border px-3 py-2.5 transition-colors",
                    checked
                      ? "border-primary/40 bg-accent/40"
                      : "border-border/80 bg-card hover:border-border",
                  )}
                >
                  <Checkbox
                    checked={checked}
                    onCheckedChange={() => toggleApp(app.id)}
                    className="mt-0.5"
                  />
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px] font-medium text-foreground">{app.name}</div>
                    <div className="text-xs text-muted-foreground">{app.summary}</div>
                  </div>
                </label>
              );
            })}
          </div>

          {selectedApps.length > 0 && (
            <label className="flex cursor-pointer items-center gap-2.5 pt-1 text-xs text-muted-foreground">
              <Checkbox
                checked={includeSampleData}
                onCheckedChange={(v) => setIncludeSampleData(Boolean(v))}
              />
              <span>
                Include a few sample items so I can explore right away (removable in 1 click)
              </span>
            </label>
          )}
        </div>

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
          {busy ? statusNote || "Creating your Homestead…" : "Create my Homestead"}
        </Button>
      </form>
    </SetupLayout>
  );
}

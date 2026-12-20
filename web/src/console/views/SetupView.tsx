import { useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, RotateCcw, Upload } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { DEFAULT_EMBLEM } from "@/lib/theme";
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
  const [mode, setMode] = useState<"setup" | "restore">(initialRestore ? "restore" : "setup");
  const [suEmail, setSuEmail] = useState("");
  const [suPassword, setSuPassword] = useState("");
  const [suName, setSuName] = useState("");
  const [code, setCode] = useState(setupCode || "");

  const [recoveryKey, setRecoveryKey] = useState("");
  const [restoreSource, setRestoreSource] = useState<"folder" | "file">("folder");
  const [folderPath, setFolderPath] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [dragOver, setDragOver] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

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
      window.location.hash = "#/data";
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
        setError("Enter the path to your Homestead backups folder.");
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
      window.location.hash = "#/data";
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

  if (mode === "restore") {
    return (
      <SetupLayout
        step={null}
        emblem={<RotateCcw className="size-5 text-primary" />}
        title="Restore from a backup"
        subtitle="Bring back your collections, users, files, and settings from an encrypted backup."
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
                  "flex cursor-pointer flex-col items-center justify-center gap-2 rounded-xl border border-dashed px-4 py-6 text-center text-sm transition-[background-color,border-color] duration-200",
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

  return (
    <SetupLayout
      step={null}
      emblem={DEFAULT_EMBLEM}
      title="Create superuser account"
      subtitle="Set up your initial operator account to manage collections, users, permissions, hooks, and API tokens."
      footer={
        <>
          <span>Restoring an existing instance?</span>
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
            autoFocus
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
          <code className="font-mono">homestead superuser create --email … --password …</code>
        </p>
      </form>
    </SetupLayout>
  );
}

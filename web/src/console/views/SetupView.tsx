import { useState, type FormEvent } from "react";
import { ArrowLeft, Home, RotateCcw } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { idFromName } from "@/lib/format";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Button } from "@/components/ui/button";
import { Alert, AlertDescription } from "@/components/ui/alert";

interface SetupViewProps {
  setupCode?: string | null;
  localKey?: string | null;
  onComplete: () => Promise<void>;
}

export function SetupView({ setupCode, localKey, onComplete }: SetupViewProps) {
  const [mode, setMode] = useState<"setup" | "restore">("setup");
  const [restoreSource, setRestoreSource] = useState<"folder" | "file">("folder");
  const [code, setCode] = useState(setupCode || "");
  const [name, setName] = useState("");
  const [recoveryKey, setRecoveryKey] = useState("");
  const [folderPath, setFolderPath] = useState("");
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  const handleSetup = async (e: FormEvent) => {
    e.preventDefault();
    setError("");
    setBusy(true);
    try {
      await api("POST", "homestead:setup", {
        setup_code: code.trim(),
        homestead_name: "Homestead",
        admin_id: idFromName(name),
        display_name: name.trim(),
        set_cookie: true,
      });
      try {
        localStorage.setItem("homestead.wizard.done", "0");
        localStorage.setItem("homestead.wizard.step", "1");
      } catch {
        // ignore
      }
      window.location.hash = "#/welcome";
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
    } else if (!file) {
      setError("Choose the backup file.");
      return;
    }
    setBusy(true);
    try {
      const res =
        restoreSource === "folder"
          ? await fetch("/v1/homestead:restoreFromFolder", {
              method: "POST",
              headers: {
                "Content-Type": "application/json",
                "X-Setup-Code": code.trim(),
                "X-Recovery-Key": recoveryKey.trim(),
                "X-Homestead-Request": "1",
              },
              body: JSON.stringify({ folder: folderPath.trim() }),
            })
          : await fetch("/v1/homestead:restore", {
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

  return (
    <div className="flex min-h-screen flex-col items-center justify-center bg-background px-4 py-12">
      <div className="w-full max-w-md space-y-5">
        <div className="flex flex-col items-center text-center">
          <div className="mb-3 flex size-12 items-center justify-center rounded-2xl bg-primary/12 text-primary">
            {mode === "setup" ? <Home className="size-6" /> : <RotateCcw className="size-6" />}
          </div>
          <h1 className="text-2xl font-semibold tracking-tight text-foreground">
            {mode === "setup" ? "Set up your Homestead" : "Restore a backup"}
          </h1>
          <p className="mt-1 text-sm text-muted-foreground">
            {mode === "setup"
              ? "Your data stays on this computer."
              : "Bring back your data, files, apps, and people."}
          </p>
        </div>

        <Card>
          <CardHeader className="sr-only">
            <CardTitle>{mode === "setup" ? "Setup" : "Restore"}</CardTitle>
            <CardDescription>First-time Homestead setup</CardDescription>
          </CardHeader>
          <CardContent className="pt-6">
            {mode === "setup" ? (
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
                      Shown when your Homestead first started.
                    </p>
                  </div>
                )}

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

                {error && (
                  <Alert variant="destructive">
                    <AlertDescription>{error}</AlertDescription>
                  </Alert>
                )}

                <Button type="submit" className="w-full" disabled={busy}>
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

                <div className="grid grid-cols-2 gap-1.5 rounded-lg bg-muted p-1">
                  <button
                    type="button"
                    onClick={() => {
                      setError("");
                      setRestoreSource("folder");
                    }}
                    className={`rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors ${
                      restoreSource === "folder"
                        ? "bg-card text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                  >
                    Backup folder
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setError("");
                      setRestoreSource("file");
                    }}
                    className={`rounded-md px-2.5 py-1.5 text-xs font-medium transition-colors ${
                      restoreSource === "file"
                        ? "bg-card text-foreground shadow-xs"
                        : "text-muted-foreground hover:text-foreground"
                    }`}
                  >
                    Portable file (.hsbackup)
                  </button>
                </div>

                {restoreSource === "folder" ? (
                  <div className="space-y-1.5">
                    <Label htmlFor="backup-folder-path">Backup folder path</Label>
                    <Input
                      id="backup-folder-path"
                      value={folderPath}
                      onChange={(e) => setFolderPath(e.target.value)}
                      placeholder="/Volumes/Backup/Homestead Backups"
                      autoComplete="off"
                      required
                    />
                    <p className="text-xs text-muted-foreground">
                      Restores the latest snapshot and all deduplicated photos directly from disk.
                    </p>
                  </div>
                ) : (
                  <div className="space-y-1.5">
                    <Label htmlFor="backup-file">Portable backup file (.hsbackup)</Label>
                    <Input
                      id="backup-file"
                      type="file"
                      accept=".hsbackup"
                      onChange={(e) => setFile(e.target.files?.[0] || null)}
                      required
                    />
                  </div>
                )}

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
                    {busy ? "Restoring…" : "Restore"}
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
              Restore a backup
            </button>
          </p>
        )}
      </div>
    </div>
  );
}

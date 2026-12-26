import { useState, type DragEvent, type FormEvent } from "react";
import { ArrowLeft, Upload } from "lucide-react";
import { api, ApiError } from "@/lib/api";
import { cn } from "@/lib/utils";
import { SetupLayout } from "../components/SetupLayout";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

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
            "X-Homestead-Console": "1",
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
            "X-Homestead-Console": "1",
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
        title="Restore from backup"
        subtitle="Restore collections, users, files, and settings from an encrypted backup."
      >
        <form onSubmit={handleRestore} className="flex flex-col gap-4">
          <FieldGroup className="gap-4">
            {!setupCode && (
              <Field>
                <FieldLabel htmlFor="restore-code">Setup code</FieldLabel>
                <Input
                  id="restore-code"
                  value={code}
                  onChange={(e) => setCode(e.target.value)}
                  autoComplete="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className="font-mono text-xs"
                  required
                />
              </Field>
            )}

            <Tabs
              value={restoreSource}
              onValueChange={(v) => {
                setError("");
                setRestoreSource(v as "folder" | "file");
              }}
            >
              <TabsList className="grid w-full grid-cols-2">
                <TabsTrigger value="folder">Backup folder</TabsTrigger>
                <TabsTrigger value="file">Portable file</TabsTrigger>
              </TabsList>

              <TabsContent value="folder" className="pt-3">
                <Field>
                  <FieldLabel htmlFor="backup-folder-path">Backup folder path</FieldLabel>
                  <Input
                    id="backup-folder-path"
                    value={folderPath}
                    onChange={(e) => setFolderPath(e.target.value)}
                    placeholder="/Volumes/Backup/Homestead Backups"
                    autoComplete="off"
                    className="font-mono text-xs"
                    required
                  />
                </Field>
              </TabsContent>

              <TabsContent value="file" className="pt-3">
                <Field>
                  <FieldLabel htmlFor="backup-file">Portable backup file (.hsbackup)</FieldLabel>
                  <label
                    htmlFor="backup-file"
                    onDragOver={(e) => {
                      e.preventDefault();
                      setDragOver(true);
                    }}
                    onDragLeave={() => setDragOver(false)}
                    onDrop={handleDrop}
                    className={cn(
                      "flex cursor-pointer flex-col items-center justify-center gap-2 rounded-lg border border-dashed px-4 py-6 text-center text-xs transition-colors",
                      dragOver
                        ? "border-primary bg-accent/60"
                        : "border-border bg-muted/40 hover:border-primary/50",
                    )}
                  >
                    <Upload className="size-4 text-muted-foreground" />
                    {file ? (
                      <span className="font-mono font-medium text-foreground">{file.name}</span>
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
                </Field>
              </TabsContent>
            </Tabs>

            <Field>
              <FieldLabel htmlFor="recovery-key">Recovery key</FieldLabel>
              <Input
                id="recovery-key"
                value={recoveryKey}
                onChange={(e) => setRecoveryKey(e.target.value)}
                autoComplete="off"
                autoCorrect="off"
                spellCheck={false}
                placeholder="XXXX-XXXX-XXXX-…"
                className="font-mono text-xs"
                required
              />
            </Field>
          </FieldGroup>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          <div className="flex items-center gap-2 pt-1">
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                setError("");
                setMode("setup");
              }}
            >
              <ArrowLeft data-icon="inline-start" />
              Back
            </Button>
            <Button type="submit" className="flex-1" disabled={busy}>
              {busy ? "Restoring…" : "Restore backup"}
            </Button>
          </div>
        </form>
      </SetupLayout>
    );
  }

  return (
    <SetupLayout
      title="Create superuser account"
      subtitle="Set up your initial operator account to manage collections, users, policies, hooks, and tokens."
      footer={
        <>
          <span>Restoring an existing instance?</span>
          <Button
            type="button"
            variant="link"
            size="sm"
            className="h-auto p-0 text-xs"
            onClick={() => {
              setError("");
              setMode("restore");
            }}
          >
            Restore from backup
          </Button>
        </>
      }
    >
      <form onSubmit={handleBootstrapSuperuser} className="flex flex-col gap-4">
        <FieldGroup className="gap-4">
          {!setupCode && (
            <Field>
              <FieldLabel htmlFor="hb-setup-code">Setup code (if required)</FieldLabel>
              <Input
                id="hb-setup-code"
                value={code}
                onChange={(e) => setCode(e.target.value)}
                autoComplete="off"
                autoCorrect="off"
                spellCheck={false}
                placeholder="Optional if started without a setup code"
                className="font-mono text-xs"
              />
            </Field>
          )}
          <Field>
            <FieldLabel htmlFor="hb-su-email">Email</FieldLabel>
            <Input
              id="hb-su-email"
              name="email"
              type="email"
              required
              autoComplete="username"
              autoCorrect="off"
              autoCapitalize="none"
              spellCheck={false}
              placeholder="admin@example.com"
              value={suEmail}
              onChange={(e) => setSuEmail(e.target.value)}
              autoFocus
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="hb-su-name">Display name (optional)</FieldLabel>
            <Input
              id="hb-su-name"
              name="name"
              autoComplete="name"
              placeholder="Admin"
              value={suName}
              onChange={(e) => setSuName(e.target.value)}
            />
          </Field>
          <Field>
            <FieldLabel htmlFor="hb-su-password">Password (8+ characters)</FieldLabel>
            <Input
              id="hb-su-password"
              name="password"
              type="password"
              required
              minLength={8}
              autoComplete="new-password"
              value={suPassword}
              onChange={(e) => setSuPassword(e.target.value)}
            />
          </Field>
        </FieldGroup>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <Button type="submit" disabled={busy} className="w-full">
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

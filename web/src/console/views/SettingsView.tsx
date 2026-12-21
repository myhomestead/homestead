import { useCallback, useEffect, useState } from "react";
import {
  Copy,
  Download,
  HardDrive,
  KeyRound,
  Loader2,
  Palette,
  RefreshCw,
  Save,
  ShieldCheck,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { getColorScheme, setColorScheme, type ColorSchemeMode } from "@/lib/theme";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Skeleton } from "@/components/ui/skeleton";

async function copyText(text: string, msg = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(msg);
  } catch {
    window.prompt("Copy this:", text);
  }
}

function formatBytes(bytes: number): string {
  if (!bytes || bytes < 1024) return `${bytes || 0} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / 1048576).toFixed(1)} MB`;
  return `${(bytes / 1073741824).toFixed(2)} GB`;
}

export function SettingsView({ query: _query }: { query?: string }) {
  const { homestead, refreshHomestead } = useHomestead();
  const [loading, setLoading] = useState(true);

  // Appearance
  const [displayName, setDisplayName] = useState("");
  const [savingName, setSavingName] = useState(false);
  const [colorMode, setColorMode] = useState<ColorSchemeMode>(getColorScheme);

  // Backups
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [backupDir, setBackupDir] = useState("");
  const [backupBlobMode, setBackupBlobMode] = useState<"deduplicated" | "db_only">("deduplicated");
  const [backupRepo, setBackupRepo] = useState<any>(null);
  const [backups, setBackups] = useState<any[]>([]);
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [backingUp, setBackingUp] = useState(false);
  const [verifyKey, setVerifyKey] = useState("");
  const [verifying, setVerifying] = useState(false);
  const [verification, setVerification] = useState<{ ok: boolean; backup_name: string; decrypted_ok: boolean; detail: string } | null>(null);

  // Auth events
  const [events, setEvents] = useState<any[]>([]);
  const [loadErrors, setLoadErrors] = useState<string[]>([]);

  const load = useCallback(async () => {
    const errors: string[] = [];
    const [bkSettings, bkList, evRes] = await Promise.all([
      api<any>("GET", "homestead/backup-settings").catch((e) => { errors.push(`Backup settings: ${e.message}`); return null; }),
      api<{ results?: any[]; repo?: any }>("GET", "backups").catch((e) => { errors.push(`Backups: ${e.message}`); return null; }),
      api<{ results?: any[] }>("GET", "auth-events").catch((e) => { errors.push(`Security events: ${e.message}`); return null; }),
    ]);
    setLoadErrors(errors);
    if (bkSettings) {
      setBackupSettings(bkSettings);
      setBackupDir(bkSettings.folder || bkSettings.directory || "");
      setBackupBlobMode(bkSettings.blob_mode === "db_only" ? "db_only" : "deduplicated");
    }
    setBackupRepo(bkList?.repo || bkSettings?.repo || null);
    setBackups(bkList?.results || []);
    setEvents((evRes?.results || []).slice(0, 20));
    setLoading(false);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  useEffect(() => {
    if (homestead?.display_name) setDisplayName(String(homestead.display_name));
  }, [homestead?.display_name]);

  const saveName = async () => {
    if (!displayName.trim()) return;
    setSavingName(true);
    try {
      await api("PATCH", "homestead", { display_name: displayName.trim() });
      await refreshHomestead();
      toast.success("Homestead name saved");
    } catch (err: any) {
      toast.error(err?.message || "Could not save name");
    } finally {
      setSavingName(false);
    }
  };

  const runBackupNow = async () => {
    setBackingUp(true);
    try {
      await api("POST", "homestead:backup", {});
      toast.success("Encrypted backup created");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Backup failed — create a recovery key first if needed");
    } finally {
      setBackingUp(false);
    }
  };

  const verifyBackup = async () => {
    setVerifying(true);
    setVerification(null);
    try {
      const result = await api<{ ok: boolean; backup_name: string; decrypted_ok: boolean; detail: string }>("POST", "homestead:verifyBackup", verifyKey.trim() ? { recovery_key: verifyKey.trim() } : {});
      setVerification(result);
    } catch (e: any) {
      setVerification({ ok: false, backup_name: "", decrypted_ok: false, detail: e?.message || "Verification failed" });
    } finally {
      setVerifyKey("");
      setVerifying(false);
    }
  };

  const createRecoveryKey = async () => {
    try {
      const res = await api<{ recovery_key?: string }>("POST", "homestead:createRecoveryKey", {});
      if (res?.recovery_key) {
        setRecoveryKey(res.recovery_key);
        toast.success("Recovery key created — save it somewhere safe");
      }
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not create recovery key");
    }
  };

  const saveBackupFolder = async () => {
    try {
      await api("PATCH", "homestead/backup-settings", { folder: backupDir.trim() });
      toast.success("Saved backup folder");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not update backup folder");
    }
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-56" />
        <Skeleton className="h-44 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="Settings"
        description="Manage backups, appearance, and security."
      />

      <a href="#/ai" className="text-sm text-primary hover:underline">AI providers &amp; configuration →</a>

      {loadErrors.length > 0 && <Alert variant="destructive"><AlertDescription>Some settings could not be loaded: {loadErrors.join("; ")} <button className="underline" onClick={load}>Try again</button></AlertDescription></Alert>}

      {/* 1. Encrypted Backups */}
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2">
            <HardDrive className="size-4 text-primary" />
            <CardTitle className="text-base">Encrypted Backups &amp; Recovery</CardTitle>
          </div>
          <CardDescription>
            Automatic daily encrypted backups of your SQLite database and files to iCloud Drive,
            Dropbox, Google Drive, or an external drive.
          </CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          <div className="space-y-3 rounded-lg border p-4">
            <div><h3 className="text-sm font-semibold">Verify the latest backup</h3><p className="mt-1 text-xs text-muted-foreground">Without a recovery key, this checks the backup header. Enter the key to also check the database and included files.</p></div>
            <div className="flex flex-wrap gap-2"><Input type="password" autoComplete="off" aria-label="Recovery key for verification (optional)" placeholder="Recovery key (optional)" value={verifyKey} onChange={(event) => setVerifyKey(event.target.value)} className="min-w-0 flex-1" /><Button type="button" variant="outline" disabled={verifying} onClick={verifyBackup}>{verifying ? "Verifying…" : "Verify latest"}</Button></div>
            {verification && <Alert variant={verification.ok ? "default" : "destructive"}><AlertDescription><strong>{verification.ok ? (verification.decrypted_ok ? "Full verification passed" : "Header check passed") : "Verification failed"}</strong>{verification.backup_name && ` · ${verification.backup_name}`}<span className="mt-1 block">{verification.detail}</span></AlertDescription></Alert>}
          </div>
          <div className="rounded-lg border p-4"><h3 className="text-sm font-semibold">Restore on a new Homestead</h3><p className="mt-1 text-xs text-muted-foreground">Start an unconfigured Homestead, choose “Restore from a backup” during setup, and provide the backup folder or portable file and your recovery key. Restore replaces the new instance’s data.</p></div>
          {recoveryKey && (
            <Alert className="border-primary/30 bg-accent/40">
              <KeyRound className="size-4" />
              <AlertDescription className="space-y-2 text-xs">
                <p className="font-medium text-foreground">
                  Save this emergency recovery key now (shown once):
                </p>
                <div className="flex flex-wrap items-center gap-2">
                  <code className="rounded bg-background px-2.5 py-1 font-mono text-xs break-all">
                    {recoveryKey}
                  </code>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => copyText(recoveryKey, "Recovery key copied")}
                  >
                    Copy
                  </Button>
                </div>
              </AlertDescription>
            </Alert>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Input
              value={backupDir}
              onChange={(e) => setBackupDir(e.target.value)}
              placeholder="Backup folder path (e.g. ~/Library/Mobile Documents/com~apple~CloudDocs/Homestead Backups)"
              className="flex-1 min-w-[260px]"
            />
            <Button type="button" variant="outline" onClick={saveBackupFolder}>
              Save path
            </Button>
          </div>

          <div className="space-y-2">
            <Label>Photos &amp; files in backups</Label>
            <div className="grid gap-2 sm:grid-cols-2">
              {[
                {
                  value: "deduplicated" as const,
                  title: "Deduplicated (Recommended)",
                  desc: "Each photo or file is encrypted once and shared across daily snapshots.",
                },
                {
                  value: "db_only" as const,
                  title: "Database only",
                  desc: "Records, settings, and users only — smallest cloud footprint.",
                },
              ].map((opt) => {
                const active = backupBlobMode === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    onClick={async () => {
                      if (active) return;
                      setBackupBlobMode(opt.value);
                      try {
                        const res = await api<any>("PATCH", "homestead/backup-settings", {
                          blob_mode: opt.value,
                        });
                        setBackupSettings(res || {});
                        setBackupRepo(res?.repo || backupRepo);
                        toast.success(
                          opt.value === "db_only"
                            ? "Switched to database-only backups"
                            : "Switched to deduplicated backups (photos included)",
                        );
                      } catch (e: any) {
                        setBackupBlobMode(backupSettings?.blob_mode === "db_only" ? "db_only" : "deduplicated");
                        toast.error(e?.message || "Could not update backup mode");
                      }
                    }}
                    className={`rounded-lg border p-3 text-left transition-colors ${
                      active
                        ? "border-primary bg-accent/50"
                        : "border-border hover:bg-muted/40"
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-sm font-medium text-foreground">{opt.title}</span>
                      {active && <Badge variant="secondary">Active</Badge>}
                    </div>
                    <p className="mt-1 text-xs text-muted-foreground">{opt.desc}</p>
                  </button>
                );
              })}
            </div>
            {backupRepo && (backupRepo.snapshot_count > 0 || backupRepo.blob_count > 0) && (
              <p className="text-xs text-muted-foreground">
                Repository usage:{" "}
                <strong>
                  {backupRepo.snapshot_count || 0}{" "}
                  {backupRepo.snapshot_count === 1 ? "snapshot" : "snapshots"}
                </strong>{" "}
                ({formatBytes(backupRepo.snapshot_bytes || 0)})
                {backupRepo.blob_count > 0
                  ? ` sharing ${backupRepo.blob_count} deduplicated ${
                      backupRepo.blob_count === 1 ? "file" : "files"
                    } (${formatBytes(backupRepo.blob_bytes || 0)})`
                  : " (no deduplicated files stored)"}
                .
              </p>
            )}
          </div>

          <div className="flex flex-wrap gap-2">
            <Button type="button" disabled={backingUp} onClick={runBackupNow}>
              <RefreshCw className={`mr-1.5 size-4 ${backingUp ? "animate-spin" : ""}`} />
              {backingUp ? "Backing up…" : "Back up now"}
            </Button>
            {!(backupSettings?.recovery_key_set || backupSettings?.has_recovery_key) && (
              <Button type="button" variant="outline" onClick={createRecoveryKey}>
                <KeyRound className="mr-1.5 size-4" />
                Create recovery key
              </Button>
            )}
          </div>

          {backups.length > 0 && (
            <div className="divide-y divide-border rounded-lg border border-border">
              {backups.slice(0, 10).map((b: any) => (
                <div
                  key={b.name}
                  className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-xs"
                >
                  <div className="flex flex-wrap items-center gap-2 min-w-0">
                    <span className="truncate font-mono text-foreground">{b.name}</span>
                    {b.blob_mode === "db_only" ? (
                      <Badge variant="outline">DB only</Badge>
                    ) : b.format === 2 ? (
                      <Badge variant="secondary">Deduplicated</Badge>
                    ) : (
                      <Badge variant="outline">Portable</Badge>
                    )}
                    <span className="text-muted-foreground">
                      {formatBytes(b.size_bytes || 0)}
                      {b.format === 2 &&
                      b.blob_mode !== "db_only" &&
                      typeof b.blob_count === "number" &&
                      b.blob_count > 0
                        ? ` + ${b.blob_count} ${b.blob_count === 1 ? "file" : "files"} (${formatBytes(b.blob_bytes || 0)})`
                        : ""}
                    </span>
                  </div>
                  <a
                    href={`/v1/backups/${encodeURIComponent(b.name)}:download`}
                    className="inline-flex items-center gap-1 text-primary hover:underline"
                  >
                    <Download className="size-3.5" />
                    Download portable
                  </a>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="text-base">Appearance</CardTitle>
          <CardDescription>Choose a theme for this browser.</CardDescription>
        </CardHeader>
        <CardContent>
          <RadioGroup
            aria-label="Color mode"
            value={colorMode}
            onValueChange={(value) => { const mode = value as ColorSchemeMode; setColorMode(mode); setColorScheme(mode, homestead); }}
            className="flex flex-wrap gap-5"
          >
            {([['system', 'Auto'], ['light', 'Light'], ['dark', 'Dark']] as const).map(([mode, label]) => (
              <div key={mode} className="flex items-center gap-2">
                <RadioGroupItem value={mode} id={`theme-${mode}`} />
                <Label htmlFor={`theme-${mode}`}>{label}</Label>
              </div>
            ))}
          </RadioGroup>
        </CardContent>
      </Card>

      {/* 3. Homestead Name */}
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2">
            <Palette className="size-4 text-primary" />
            <CardTitle className="text-base">Homestead Identity</CardTitle>
          </div>
        </CardHeader>
        <CardContent className="flex flex-wrap gap-2">
          <Input
            value={displayName}
            onChange={(e) => setDisplayName(e.target.value)}
            placeholder="Ellis Homestead"
            className="max-w-sm"
          />
          <Button type="button" disabled={savingName} onClick={saveName}>
            <Save className="mr-1.5 size-4" />
            {savingName ? "Saving…" : "Save"}
          </Button>
        </CardContent>
      </Card>

      {/* 4. Security & Auth Events */}
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2">
            <ShieldCheck className="size-4 text-primary" />
            <CardTitle className="text-base">Recent Security &amp; Access Log</CardTitle>
          </div>
        </CardHeader>
        <CardContent>
          {loadErrors.some((error) => error.startsWith("Security events:")) ? (
            <p className="text-xs text-destructive">Security events are unavailable.</p>
          ) : events.length === 0 ? (
            <p className="text-xs text-muted-foreground">No security events recorded yet.</p>
          ) : (
            <div className="divide-y divide-border rounded-lg border border-border text-xs">
              {events.map((ev, idx) => (
                <div key={idx} className="flex flex-wrap items-center justify-between gap-2 px-3 py-2">
                  <div className="flex items-center gap-2">
                    <Badge variant="outline" className="text-[10px]">
                      {ev.action}
                    </Badge>
                    <span className="text-foreground">{ev.actor}</span>
                    {ev.target && <span className="text-muted-foreground">→ {ev.target}</span>}
                  </div>
                  <span className="text-muted-foreground">{when(ev.time)}</span>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}

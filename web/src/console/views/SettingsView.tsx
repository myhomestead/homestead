import { useCallback, useEffect, useState } from "react";
import {
  Copy,
  Download,
  HardDrive,
  KeyRound,
  RefreshCw,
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
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";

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
  const { homestead } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [colorMode, setColorMode] = useState<ColorSchemeMode>(getColorScheme);

  // Backups
  const [backupSettings, setBackupSettings] = useState<any>(null);
  const [backupDir, setBackupDir] = useState("");
  const [backupBlobMode, setBackupBlobMode] = useState<"deduplicated" | "db_only">("deduplicated");
  const [backupRepo, setBackupRepo] = useState<any>(null);
  const [backups, setBackups] = useState<any[]>([]);
  const [recoveryKey, setRecoveryKey] = useState<string | null>(null);
  const [backingUp, setBackingUp] = useState(false);

  // Auth events
  const [events, setEvents] = useState<any[]>([]);

  const load = useCallback(async () => {
    const [bkSettings, bkList, evRes] = await Promise.all([
      api<any>("GET", "homestead/backup-settings").catch(() => null),
      api<{ results?: any[]; repo?: any }>("GET", "backups").catch(() => ({ results: [], repo: null })),
      api<{ results?: any[] }>("GET", "auth-events").catch(() => ({ results: [] })),
    ]);
    if (bkSettings) {
      setBackupSettings(bkSettings);
      setBackupDir(bkSettings.folder || bkSettings.directory || "");
      setBackupBlobMode(bkSettings.blob_mode === "db_only" ? "db_only" : "deduplicated");
    }
    setBackupRepo(bkList?.repo || bkSettings?.repo || null);
    setBackups(bkList.results || []);
    setEvents((evRes.results || []).slice(0, 20));
    setLoading(false);
  }, []);

  useEffect(() => {
    load();
  }, [load]);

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
      toast.success("Backup folder saved");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not update backup folder");
    }
  };

  const handleBlobModeChange = async (value: "deduplicated" | "db_only") => {
    if (value === backupBlobMode) return;
    setBackupBlobMode(value);
    try {
      const res = await api<any>("PATCH", "homestead/backup-settings", {
        blob_mode: value,
      });
      setBackupSettings(res || {});
      setBackupRepo(res?.repo || backupRepo);
      toast.success(
        value === "db_only"
          ? "Switched to database-only backups"
          : "Switched to deduplicated backups (blobs included)",
      );
    } catch (e: any) {
      setBackupBlobMode(backupSettings?.blob_mode === "db_only" ? "db_only" : "deduplicated");
      toast.error(e?.message || "Could not update backup mode");
    }
  };

  if (loading) {
    return (
      <div className="flex flex-col gap-4">
        <Skeleton className="h-9 w-48" />
        <Skeleton className="h-44 w-full" />
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title="Settings"
        description="Manage encrypted backups, color scheme, and recent security events."
      />

      {/* Encrypted Backups */}
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2">
            <HardDrive className="size-4 text-primary" />
            <CardTitle className="text-base">Encrypted Backups &amp; Recovery</CardTitle>
          </div>
          <CardDescription>
            Daily encrypted snapshots of the SQLite database and attached blobs to a local or synced directory.
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-5">
          {recoveryKey && (
            <Alert>
              <KeyRound className="size-4" />
              <AlertDescription className="flex flex-col gap-2 text-xs">
                <p className="font-medium text-foreground">
                  Save this emergency recovery key now (shown once):
                </p>
                <div className="flex flex-wrap items-center gap-2">
                  <code className="rounded bg-muted px-2.5 py-1 font-mono text-xs break-all text-foreground">
                    {recoveryKey}
                  </code>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={() => copyText(recoveryKey, "Recovery key copied")}
                  >
                    <Copy data-icon="inline-start" />
                    Copy
                  </Button>
                </div>
              </AlertDescription>
            </Alert>
          )}

          <Field>
            <FieldLabel htmlFor="backup-dir-input">Backup directory</FieldLabel>
            <div className="flex flex-wrap items-center gap-2">
              <Input
                id="backup-dir-input"
                value={backupDir}
                onChange={(e) => setBackupDir(e.target.value)}
                placeholder="/Volumes/Backup/homestead-backups"
                className="min-w-[260px] flex-1 font-mono text-xs"
              />
              <Button type="button" variant="outline" onClick={saveBackupFolder}>
                Save path
              </Button>
            </div>
          </Field>

          <Field>
            <FieldLabel>Blob storage mode</FieldLabel>
            <RadioGroup
              aria-label="Backup blob mode"
              value={backupBlobMode}
              onValueChange={(v) => handleBlobModeChange(v as "deduplicated" | "db_only")}
              className="grid gap-3 sm:grid-cols-2"
            >
              {[
                {
                  value: "deduplicated" as const,
                  title: "Deduplicated (Recommended)",
                  desc: "Each file is encrypted once and shared across daily snapshots.",
                },
                {
                  value: "db_only" as const,
                  title: "Database only",
                  desc: "Records, schemas, and users only — smallest storage footprint.",
                },
              ].map((opt) => (
                <Label
                  key={opt.value}
                  htmlFor={`blob-mode-${opt.value}`}
                  className="flex cursor-pointer items-start gap-3 rounded-lg border border-border p-3 font-normal transition-colors hover:bg-muted/40 has-data-[state=checked]:border-primary has-data-[state=checked]:bg-accent/50"
                >
                  <RadioGroupItem
                    id={`blob-mode-${opt.value}`}
                    value={opt.value}
                    className="mt-0.5"
                  />
                  <div className="flex flex-col gap-1">
                    <span className="text-sm font-medium text-foreground">{opt.title}</span>
                    <span className="text-xs text-muted-foreground">{opt.desc}</span>
                  </div>
                </Label>
              ))}
            </RadioGroup>
            {backupRepo && (backupRepo.snapshot_count > 0 || backupRepo.blob_count > 0) && (
              <FieldDescription className="text-xs">
                Repository usage:{" "}
                <strong className="font-mono tabular-nums text-foreground">
                  {backupRepo.snapshot_count || 0}
                </strong>{" "}
                {backupRepo.snapshot_count === 1 ? "snapshot" : "snapshots"} (
                <span className="font-mono tabular-nums">{formatBytes(backupRepo.snapshot_bytes || 0)}</span>)
                {backupRepo.blob_count > 0
                  ? ` · ${backupRepo.blob_count} deduplicated ${
                      backupRepo.blob_count === 1 ? "file" : "files"
                    } (${formatBytes(backupRepo.blob_bytes || 0)})`
                  : ""}
              </FieldDescription>
            )}
          </Field>

          <div className="flex flex-wrap gap-2">
            <Button type="button" disabled={backingUp} onClick={runBackupNow}>
              <RefreshCw data-icon="inline-start" className={backingUp ? "animate-spin" : undefined} />
              {backingUp ? "Backing up…" : "Back up now"}
            </Button>
            {!(backupSettings?.recovery_key_set || backupSettings?.has_recovery_key) && (
              <Button type="button" variant="outline" onClick={createRecoveryKey}>
                <KeyRound data-icon="inline-start" />
                Create recovery key
              </Button>
            )}
          </div>

          {backups.length > 0 && (
            <div className="rounded-md border border-border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Snapshot</TableHead>
                    <TableHead>Format</TableHead>
                    <TableHead className="text-right">Size</TableHead>
                    <TableHead className="text-right">Export</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {backups.slice(0, 10).map((b: any) => (
                    <TableRow key={b.name}>
                      <TableCell className="font-mono text-xs">{b.name}</TableCell>
                      <TableCell>
                        {b.blob_mode === "db_only" ? (
                          <Badge variant="outline">DB only</Badge>
                        ) : b.format === 2 ? (
                          <Badge variant="secondary">Deduplicated</Badge>
                        ) : (
                          <Badge variant="outline">Portable</Badge>
                        )}
                      </TableCell>
                      <TableCell className="text-right font-mono text-xs tabular-nums text-muted-foreground">
                        {formatBytes(b.size_bytes || 0)}
                        {b.format === 2 &&
                        b.blob_mode !== "db_only" &&
                        typeof b.blob_count === "number" &&
                        b.blob_count > 0
                          ? ` + ${b.blob_count} files`
                          : ""}
                      </TableCell>
                      <TableCell className="text-right">
                        <Button asChild variant="ghost" size="sm" className="h-7 text-xs">
                          <a href={`/v1/backups/${encodeURIComponent(b.name)}:download`}>
                            <Download data-icon="inline-start" />
                            Download
                          </a>
                        </Button>
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          )}
        </CardContent>
      </Card>

      {/* Appearance */}
      <Card>
        <CardHeader>
          <CardTitle className="text-base">Appearance</CardTitle>
          <CardDescription>Choose a color scheme for this browser.</CardDescription>
        </CardHeader>
        <CardContent>
          <RadioGroup
            aria-label="Color mode"
            value={colorMode}
            onValueChange={(value) => {
              const mode = value as ColorSchemeMode;
              setColorMode(mode);
              setColorScheme(mode, homestead);
            }}
            className="flex flex-wrap gap-6"
          >
            {([
              ["system", "System"],
              ["light", "Light"],
              ["dark", "Dark"],
            ] as const).map(([mode, label]) => (
              <div key={mode} className="flex items-center gap-2">
                <RadioGroupItem value={mode} id={`theme-${mode}`} />
                <Label htmlFor={`theme-${mode}`}>{label}</Label>
              </div>
            ))}
          </RadioGroup>
        </CardContent>
      </Card>

      {/* Security & Auth Events */}
      <Card>
        <CardHeader>
          <div className="flex items-center gap-2">
            <ShieldCheck className="size-4 text-primary" />
            <CardTitle className="text-base">Security &amp; Access Log</CardTitle>
          </div>
          <CardDescription>Most recent authentication and administrative events.</CardDescription>
        </CardHeader>
        <CardContent>
          {events.length === 0 ? (
            <p className="text-xs text-muted-foreground">No security events recorded yet.</p>
          ) : (
            <div className="rounded-md border border-border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>Event</TableHead>
                    <TableHead>Actor</TableHead>
                    <TableHead>Target</TableHead>
                    <TableHead className="text-right">Time</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {events.map((ev, idx) => (
                    <TableRow key={idx}>
                      <TableCell>
                        <Badge variant="outline" className="font-mono text-[11px]">
                          {ev.action}
                        </Badge>
                      </TableCell>
                      <TableCell className="font-mono text-xs">{ev.actor || "—"}</TableCell>
                      <TableCell className="font-mono text-xs text-muted-foreground">
                        {ev.target || "—"}
                      </TableCell>
                      <TableCell className="text-right text-xs text-muted-foreground">
                        {when(ev.time)}
                      </TableCell>
                    </TableRow>
                  ))}
                </TableBody>
              </Table>
            </div>
          )}
        </CardContent>
      </Card>
    </div>
  );
}

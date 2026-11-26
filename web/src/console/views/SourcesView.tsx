import { useCallback, useEffect, useState } from "react";
import {
  ArrowRight,
  CheckCircle2,
  Download,
  FolderInput,
  Mail,
  Pause,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Webhook,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { PageHeader } from "@/components/shared/page-header";
import { EmptyState } from "@/components/shared/empty-state";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

interface InstalledSource {
  id: string;
  display_name: string;
  version: string;
  manifest: {
    description?: string;
    emits: string[];
    capabilities: {
      network?: { allow: string[] };
      auth?: { kind: string; provider?: string };
      fs?: { mode: string };
      webhook?: { max_body_bytes: number };
    };
    config: Array<{
      name: string;
      kind: string;
      label?: string;
      description?: string;
      default?: any;
      values?: string[];
    }>;
  };
}

interface SourceExample {
  id: string;
  display_name: string;
  version: string;
  description: string;
  emits: string[];
  capability_summary: string[];
}

interface IntakeTarget {
  app_id: string;
  app_display_name: string;
  handler_id: string;
  accepts: string[];
}

interface Pipeline {
  id: string;
  display_name: string;
  source_id: string;
  target_app_id: string;
  intake_handler_id: string;
  folder_path?: string;
  enabled: boolean;
  last_run_time?: string;
  last_run_status?: string;
  last_run_summary?: {
    imported?: number;
    updated?: number;
    skipped?: number;
    failed?: number;
  };
  auth_status: {
    configured: boolean;
    connected: boolean;
  };
}

function sourceIcon(id: string) {
  if (id.includes("gmail") || id.includes("mail")) return Mail;
  if (id.includes("folder")) return FolderInput;
  return Webhook;
}

export function SourcesView() {
  const [loading, setLoading] = useState(true);
  const [sources, setSources] = useState<InstalledSource[]>([]);
  const [examples, setExamples] = useState<SourceExample[]>([]);
  const [pipelines, setPipelines] = useState<Pipeline[]>([]);
  const [targets, setTargets] = useState<IntakeTarget[]>([]);
  const [busyId, setBusyId] = useState<string | null>(null);

  const [createOpen, setCreateOpen] = useState(false);
  const [newName, setNewName] = useState("");
  const [newSourceId, setNewSourceId] = useState("");
  const [newTargetKey, setNewTargetKey] = useState("");
  const [newFolderPath, setNewFolderPath] = useState("");
  const [newTags, setNewTags] = useState("");
  const [creating, setCreating] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const [srcRes, exRes, plRes] = await Promise.all([
        api<{ results: InstalledSource[] }>("GET", "sources"),
        api<{ results: SourceExample[] }>("GET", "sources/examples"),
        api<{ results: Pipeline[]; intake_targets: IntakeTarget[] }>("GET", "pipelines"),
      ]);
      setSources(srcRes.results || []);
      setExamples(exRes.results || []);
      setPipelines(plRes.results || []);
      setTargets(plRes.intake_targets || []);
    } catch (e: any) {
      toast.error(e?.message || "Could not load sources");
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load();
  }, [load]);

  const installedIds = new Set(sources.map((s) => s.id));
  const selectedSource = sources.find((s) => s.id === newSourceId);
  const compatibleTargets = selectedSource
    ? targets.filter((t) =>
        selectedSource.manifest.emits.some((k) => t.accepts.includes(k)),
      )
    : targets;

  const installBuiltIn = async (id: string) => {
    setBusyId(`install:${id}`);
    try {
      await api("POST", "sources:installExample", { id });
      toast.success(`Installed ${id} source`);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not install source");
    } finally {
      setBusyId(null);
    }
  };

  const syncNow = async (pl: Pipeline) => {
    setBusyId(`sync:${pl.id}`);
    try {
      const run = await api<any>("POST", `pipelines/${pl.id}:sync`, {});
      toast.success(
        `Synced ${pl.display_name}: ${run.imported_count || 0} imported, ${run.skipped_count || 0} skipped`,
      );
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Sync failed");
    } finally {
      setBusyId(null);
    }
  };

  const toggleEnabled = async (pl: Pipeline) => {
    setBusyId(`toggle:${pl.id}`);
    try {
      await api("PATCH", `pipelines/${pl.id}`, { enabled: !pl.enabled });
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not update pipeline");
    } finally {
      setBusyId(null);
    }
  };

  const createPipeline = async () => {
    if (!newName.trim() || !newSourceId || !newTargetKey) {
      toast.error("Choose a name, source, and target app");
      return;
    }
    const [target_app_id, intake_handler_id] = newTargetKey.split("::");
    const tags = newTags
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    setCreating(true);
    try {
      const created = await api<Pipeline>("POST", "pipelines", {
        display_name: newName.trim(),
        source_id: newSourceId,
        target_app_id,
        intake_handler_id,
        config: {},
        defaults: tags.length > 0 ? { tags } : {},
        folder_path: newFolderPath.trim() || null,
        enabled: false,
      });
      toast.success(`Created pipeline "${created.display_name}"`);
      setCreateOpen(false);
      setNewName("");
      setNewFolderPath("");
      setNewTags("");
      window.location.hash = `#/sources/${created.id}`;
    } catch (e: any) {
      toast.error(e?.message || "Could not create pipeline");
    } finally {
      setCreating(false);
    }
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-36 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="Sources & Pipelines"
        description="Bring files, emails, and external feeds into your Homestead safely. Sources are strictly one-way and can never read your existing family data."
        actions={
          <Button
            onClick={() => {
              if (sources.length > 0 && !newSourceId) setNewSourceId(sources[0].id);
              if (targets.length > 0 && !newTargetKey) {
                setNewTargetKey(`${targets[0].app_id}::${targets[0].handler_id}`);
              }
              setCreateOpen(true);
            }}
            disabled={sources.length === 0 || targets.length === 0}
          >
            <Plus className="mr-1.5 h-4 w-4" />
            New pipeline
          </Button>
        }
      />

      <Card className="border-emerald-500/20 bg-emerald-500/5">
        <CardContent className="flex items-start gap-3 py-3 text-sm">
          <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-emerald-600" />
          <p className="text-muted-foreground">
            <span className="font-medium text-foreground">One-way airlock:</span> Source plugins
            can only connect to their declared hosts or one folder you choose, and can only send
            new items inward—they have zero read access to your Homestead records or files.
          </p>
        </CardContent>
      </Card>

      {/* Active Pipelines */}
      <section className="space-y-3">
        <h2 className="text-sm font-semibold uppercase tracking-wide text-muted-foreground">
          Pipelines
        </h2>
        {pipelines.length === 0 ? (
          <EmptyState
            icon={<FolderInput className="h-6 w-6" />}
            title="No pipelines wired yet"
            detail={
              targets.length === 0
                ? "Install an app that supports intake (like Documents) and a source plugin below to start importing automatically."
                : "Install a source plugin below, then click New pipeline to connect Gmail, a watched folder, or Quick Drop into Documents."
            }
          />
        ) : (
          <div className="grid gap-3">
            {pipelines.map((pl) => {
              const Icon = sourceIcon(pl.source_id);
              const sum = pl.last_run_summary;
              return (
                <Card key={pl.id} className="transition-colors hover:border-primary/40">
                  <CardContent className="flex flex-wrap items-center justify-between gap-4 py-4">
                    <div className="flex items-start gap-3">
                      <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-primary/10 text-primary">
                        <Icon className="h-5 w-5" />
                      </div>
                      <div className="space-y-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <a
                            href={`#/sources/${pl.id}`}
                            className="font-semibold hover:underline"
                          >
                            {pl.display_name}
                          </a>
                          <Badge variant={pl.enabled ? "default" : "secondary"}>
                            {pl.enabled ? "Active" : "Paused"}
                          </Badge>
                          {pl.last_run_status && (
                            <Badge
                              variant={
                                pl.last_run_status === "failed"
                                  ? "destructive"
                                  : "outline"
                              }
                            >
                              {pl.last_run_status}
                            </Badge>
                          )}
                        </div>
                        <div className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
                          <span className="font-mono">{pl.source_id}</span>
                          <ArrowRight className="h-3 w-3" />
                          <span className="font-mono">
                            {pl.target_app_id}/{pl.intake_handler_id}
                          </span>
                          {pl.folder_path && <span>· {pl.folder_path}</span>}
                        </div>
                        {pl.last_run_time && (
                          <p className="text-xs text-muted-foreground">
                            Last run {when(pl.last_run_time)}
                            {sum &&
                              ` · ${sum.imported || 0} imported, ${sum.updated || 0} updated, ${sum.skipped || 0} skipped${sum.failed ? `, ${sum.failed} failed` : ""}`}
                          </p>
                        )}
                      </div>
                    </div>

                    <div className="flex items-center gap-2">
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={busyId === `sync:${pl.id}`}
                        onClick={() => syncNow(pl)}
                      >
                        <RefreshCw
                          className={`mr-1.5 h-3.5 w-3.5 ${busyId === `sync:${pl.id}` ? "animate-spin" : ""}`}
                        />
                        Sync now
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={busyId === `toggle:${pl.id}`}
                        onClick={() => toggleEnabled(pl)}
                        title={pl.enabled ? "Pause pipeline" : "Enable pipeline"}
                      >
                        {pl.enabled ? (
                          <Pause className="h-4 w-4" />
                        ) : (
                          <Play className="h-4 w-4" />
                        )}
                      </Button>
                      <Button size="sm" asChild>
                        <a href={`#/sources/${pl.id}`}>Configure</a>
                      </Button>
                    </div>
                  </CardContent>
                </Card>
              );
            })}
          </div>
        )}
      </section>

      {/* Built-in & Installed Source Plugins */}
      <section className="space-y-3">
        <h2 className="text-sm font-semibold uppercase tracking-wide text-muted-foreground">
          Source Plugins
        </h2>
        <div className="grid gap-3 md:grid-cols-3">
          {examples.map((ex) => {
            const installed = installedIds.has(ex.id);
            const Icon = sourceIcon(ex.id);
            return (
              <Card key={ex.id}>
                <CardHeader className="pb-2">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <Icon className="h-4 w-4 text-primary" />
                      <CardTitle className="text-base">{ex.display_name}</CardTitle>
                    </div>
                    {installed ? (
                      <Badge variant="secondary" className="gap-1">
                        <CheckCircle2 className="h-3 w-3" /> Installed
                      </Badge>
                    ) : (
                      <Badge variant="outline">v{ex.version}</Badge>
                    )}
                  </div>
                  <CardDescription className="text-xs">{ex.description}</CardDescription>
                </CardHeader>
                <CardContent className="space-y-3">
                  <ul className="space-y-1 text-xs text-muted-foreground">
                    {ex.capability_summary.slice(0, 3).map((line, i) => (
                      <li key={i}>• {line}</li>
                    ))}
                  </ul>
                  {!installed && (
                    <Button
                      size="sm"
                      className="w-full"
                      disabled={busyId === `install:${ex.id}`}
                      onClick={() => installBuiltIn(ex.id)}
                    >
                      <Download className="mr-1.5 h-3.5 w-3.5" />
                      Install source
                    </Button>
                  )}
                </CardContent>
              </Card>
            );
          })}
        </div>
      </section>

      {/* Create Pipeline Dialog */}
      <Dialog open={createOpen} onOpenChange={setCreateOpen}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Create ingestion pipeline</DialogTitle>
            <DialogDescription>
              Connect an installed Source plugin to an app’s intake handler. You can preview items
              before turning automatic syncing on.
            </DialogDescription>
          </DialogHeader>
          <div className="space-y-4">
            <div className="space-y-1.5">
              <Label htmlFor="pl-name">Pipeline name</Label>
              <Input
                id="pl-name"
                placeholder="e.g. Family Gmail (Receipts) or ScanSnap Folder"
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
              />
            </div>
            <div className="space-y-1.5">
              <Label>Source plugin</Label>
              <Select value={newSourceId} onValueChange={setNewSourceId}>
                <SelectTrigger>
                  <SelectValue placeholder="Choose a source" />
                </SelectTrigger>
                <SelectContent>
                  {sources.map((s) => (
                    <SelectItem key={s.id} value={s.id}>
                      {s.display_name} ({s.manifest.emits.join(", ")})
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="space-y-1.5">
              <Label>Deliver to app</Label>
              <Select value={newTargetKey} onValueChange={setNewTargetKey}>
                <SelectTrigger>
                  <SelectValue placeholder="Choose a target app" />
                </SelectTrigger>
                <SelectContent>
                  {compatibleTargets.map((t) => {
                    const key = `${t.app_id}::${t.handler_id}`;
                    return (
                      <SelectItem key={key} value={key}>
                        {t.app_display_name} ({t.accepts.join(", ")})
                      </SelectItem>
                    );
                  })}
                </SelectContent>
              </Select>
            </div>
            {selectedSource?.manifest.capabilities.fs && (
              <div className="space-y-1.5">
                <Label htmlFor="pl-folder">Folder path on this computer</Label>
                <Input
                  id="pl-folder"
                  placeholder="/Users/you/Documents/Homestead Inbox"
                  value={newFolderPath}
                  onChange={(e) => setNewFolderPath(e.target.value)}
                />
              </div>
            )}
            <div className="space-y-1.5">
              <Label htmlFor="pl-tags">Default tags (optional, comma-separated)</Label>
              <Input
                id="pl-tags"
                placeholder="e.g. email, taxes"
                value={newTags}
                onChange={(e) => setNewTags(e.target.value)}
              />
            </div>
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setCreateOpen(false)}>
              Cancel
            </Button>
            <Button onClick={createPipeline} disabled={creating}>
              {creating ? "Creating…" : "Create pipeline"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}

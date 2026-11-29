import { useCallback, useEffect, useState, type FormEvent } from "react";
import {
  AlertTriangle,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Sparkles,
  Trash2,
  Unlink,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { downloadText, formatKind, when, words } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { BindingSummary } from "../components/InstallCard";
import { PageHeader } from "@/components/shared/page-header";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table";

function countLabel(n: number, verb: string): string {
  return `${verb} ${n} ${n === 1 ? "record" : "records"}`;
}

function undoSummary(res: { restored?: number; deleted?: number }): string {
  const parts: string[] = [];
  if (res.restored) parts.push(countLabel(res.restored, "restore"));
  if (res.deleted) parts.push(countLabel(res.deleted, "remove"));
  return parts.join(" and ");
}

export function AppDetailView({ id }: { id: string }) {
  const { me, refreshTypes, navigate } = useHomestead();
  const isAdmin = me?.role === "admin";

  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [app, setApp] = useState<any>(null);
  const [versions, setVersions] = useState<any[]>([]);
  const [runs, setRuns] = useState<any[]>([]);
  const [bindings, setBindings] = useState<any[]>([]);
  const [aiPolicy, setAiPolicy] = useState<any>(null);
  const [aiSettings, setAiSettings] = useState<any>(null);
  const [aiPolicyStatus, setAiPolicyStatus] = useState("");
  const [grants, setGrants] = useState<any[]>([]);
  const [people, setPeople] = useState<any[]>([]);
  const [groups, setGroups] = useState<any[]>([]);
  const [collectionDefaults, setCollectionDefaults] = useState<Record<string, string>>({});
  const [grantGrantee, setGrantGrantee] = useState("");
  const [grantTarget, setGrantTarget] = useState("");
  const [grantRole, setGrantRole] = useState("app_access");
  const [grantCaps, setGrantCaps] = useState<Record<string, "inherit" | "allow" | "deny">>({});
  const [grantBusy, setGrantBusy] = useState(false);

  const [undoState, setUndoState] = useState<
    | { phase: "idle" }
    | { phase: "checking" }
    | { phase: "empty" }
    | { phase: "preview"; data: any }
    | { phase: "undoing" }
    | { phase: "done"; message: string }
  >({ phase: "idle" });

  const [diskSyncState, setDiskSyncState] = useState<
    | { phase: "idle" }
    | { phase: "checking" }
    | { phase: "preview"; data: any }
    | { phase: "syncing" }
  >({ phase: "idle" });

  const loadData = useCallback(async () => {
    setError("");
    try {
      const [appData, versionsRes, runsRes, bindingsRes] = await Promise.all([
        api("GET", `apps/${id}`),
        api("GET", `apps/${id}/versions`).catch(() => ({ results: [] })),
        api("GET", `apps/${id}/runs`).catch(() => ({ results: [] })),
        api("GET", `bindings?app=${encodeURIComponent(id)}`).catch(() => ({ results: [] })),
      ]);
      setApp(appData);
      setVersions(versionsRes.results || []);
      setRuns(runsRes.results || []);
      setBindings(Array.isArray(bindingsRes.results) ? bindingsRes.results : []);

      if (isAdmin) {
        const [grantsRes, peopleRes, groupsRes, permsRes] = await Promise.all([
          api("GET", `grants?app=${encodeURIComponent(id)}`).catch(() => ({ results: [] })),
          api("GET", "people?max_page_size=200").catch(() => ({ results: [] })),
          api("GET", "groups").catch(() => ({ results: [] })),
          api("GET", "permissions").catch(() => ({ collections: {} })),
        ]);
        setGrants(grantsRes.results || []);
        setPeople(peopleRes.results || []);
        setGroups(groupsRes.results || []);
        const defaults: Record<string, string> = {};
        for (const [k, v] of Object.entries<any>(permsRes?.collections || {})) {
          if (v?.member_default) defaults[k] = v.member_default;
        }
        setCollectionDefaults(defaults);
      }

      const usesAi =
        Array.isArray(appData.scopes) &&
        appData.scopes.some((s: string) => s === "ai:use" || s === "ai:vision");
      if (isAdmin && usesAi) {
        const [pol, settings] = await Promise.all([
          api("GET", `apps/${encodeURIComponent(id)}/ai-policy`).catch(() => null),
          api("GET", "homestead/ai-settings").catch(() => ({
            mode: "off",
            default_daily_calls_local: 100,
            default_daily_calls_cloud: 50,
          })),
        ]);
        setAiPolicy(pol);
        setAiSettings(settings);
      } else {
        setAiPolicy(null);
        setAiSettings(null);
      }
    } catch (err: any) {
      setError(err?.message || String(err));
    } finally {
      setLoading(false);
    }
  }, [id, isAdmin]);

  useEffect(() => {
    setLoading(true);
    setUndoState({ phase: "idle" });
    loadData();
  }, [loadData]);

  const handleToggleLocalOnly = async (checked: boolean) => {
    setAiPolicyStatus("Saving…");
    try {
      const updated = await api("PATCH", `apps/${encodeURIComponent(id)}/ai-policy`, {
        local_only: checked,
      });
      setAiPolicy((prev: any) => (prev ? { ...prev, local_only: updated.local_only } : updated));
      setAiPolicyStatus(
        updated.local_only
          ? "Locked to local AI on this computer."
          : "Allowed to use your Homestead's configured AI provider.",
      );
    } catch (err: any) {
      setAiPolicyStatus("");
      toast.error(err?.message || "Could not update AI policy");
    }
  };

  const handleUnlink = async (b: any) => {
    if (
      !window.confirm(
        `Unlink ${app.display_name}'s "${b.app_collection}" from "${b.target_collection}"? Your household records stay safe, and the app will stop reading or writing through this link.`,
      )
    ) {
      return;
    }
    try {
      await api("DELETE", `bindings/${encodeURIComponent(b.id)}`);
      await refreshTypes();
      toast.success("Collection unlinked");
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not unlink collection");
    }
  };

  const handleRollback = async (version: string) => {
    try {
      await api("POST", `apps/${id}:rollback`, { version });
      await refreshTypes();
      toast.success(`Switched to version ${version}`);
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not switch version");
    }
  };

  const handleStartUndo = async () => {
    setUndoState({ phase: "checking" });
    try {
      const preview = await api("POST", `apps/${encodeURIComponent(id)}:undoChanges`, {
        dry_run: true,
      });
      const total = (preview.restored || 0) + (preview.deleted || 0);
      if (!total) {
        setUndoState({ phase: "empty" });
      } else {
        setUndoState({ phase: "preview", data: preview });
      }
    } catch (err: any) {
      setUndoState({ phase: "idle" });
      toast.error(err?.message || "Could not check changes");
    }
  };

  const handleConfirmUndo = async () => {
    setUndoState({ phase: "undoing" });
    try {
      const result = await api("POST", `apps/${encodeURIComponent(id)}:undoChanges`, {
        dry_run: false,
      });
      await refreshTypes();
      const doneParts: string[] = [];
      if (result.restored) {
        doneParts.push(`restored ${result.restored} ${result.restored === 1 ? "record" : "records"}`);
      }
      if (result.deleted) {
        doneParts.push(`removed ${result.deleted} ${result.deleted === 1 ? "record" : "records"}`);
      }
      setUndoState({
        phase: "done",
        message: doneParts.length
          ? `Done — ${doneParts.join(" and ")}.`
          : "No changes from this app to undo.",
      });
    } catch (err: any) {
      setUndoState({ phase: "idle" });
      toast.error(err?.message || "Could not undo changes");
    }
  };

  const handleMemberDefaultChange = async (collection: string, value: string) => {
    try {
      await api("PATCH", `types/${encodeURIComponent(collection)}`, { member_default: value });
      setCollectionDefaults((prev) => ({ ...prev, [collection]: value }));
      toast.success(`Updated member access for ${collection}`);
    } catch (err: any) {
      toast.error(err?.message || "Could not update collection access");
    }
  };

  const handleSaveAppGrant = async (e: FormEvent) => {
    e.preventDefault();
    if (!grantGrantee) return;
    const target = grantTarget.trim() || `apps/${id}`;
    const capabilities: Record<string, boolean> = {};
    for (const [k, v] of Object.entries(grantCaps)) {
      if (v === "allow") capabilities[k] = true;
      if (v === "deny") capabilities[k] = false;
    }
    setGrantBusy(true);
    try {
      await api("POST", "grants?upsert=true", {
        grantee: grantGrantee,
        target,
        app: `apps/${id}`,
        role: grantRole,
        capabilities,
      });
      toast.success("Access saved");
      setGrantTarget("");
      setGrantCaps({});
      await loadData();
    } catch (err: any) {
      toast.error(err?.message || "Could not save grant");
    } finally {
      setGrantBusy(false);
    }
  };

  const granteeLabel = (grantee: string) => {
    if (grantee.startsWith("groups/")) {
      const g = groups.find((x) => x.path === grantee || `groups/${x.id}` === grantee);
      return g ? `${g.display_name} (Group)` : grantee;
    }
    const p = people.find((x) => x.path === grantee || `people/${x.id}` === grantee);
    return p ? p.display_name : grantee;
  };

  const handlePreviewSyncFromDisk = async () => {
    setDiskSyncState({ phase: "checking" });
    try {
      const preview = await api("POST", `apps/${encodeURIComponent(id)}:previewSyncFromDisk`, {});
      setDiskSyncState({ phase: "preview", data: preview });
    } catch (err: any) {
      setDiskSyncState({ phase: "idle" });
      toast.error(err?.message || "Could not inspect changes on disk");
    }
  };

  const handleConfirmSyncFromDisk = async () => {
    setDiskSyncState({ phase: "syncing" });
    try {
      const updated = await api("POST", `apps/${encodeURIComponent(id)}:syncFromDisk`, {});
      await refreshTypes();
      setDiskSyncState({ phase: "idle" });
      toast.success(`Synced version ${updated?.version || ""} from disk`);
      await loadData();
    } catch (err: any) {
      setDiskSyncState({ phase: "idle" });
      toast.error(err?.message || "Could not sync from disk");
    }
  };
  const handleExportData = async () => {
    try {
      const data = await api("GET", `apps/${id}:exportData`);
      downloadText(`${id}-data.json`, JSON.stringify(data, null, 2));
      toast.success("Exported app data");
    } catch (err: any) {
      toast.error(err?.message || "Could not export data");
    }
  };

  const handleUninstall = async (dataMode: "keep" | "delete") => {
    const prompt =
      dataMode === "keep"
        ? `Uninstall ${app.display_name}? Its notes on your records stay.`
        : `Uninstall ${app.display_name} and remove everything it added?`;
    if (!window.confirm(prompt)) return;
    try {
      await api("POST", `apps/${id}:uninstall`, { data: dataMode });
      await refreshTypes();
      toast.success(`Uninstalled ${app.display_name}`);
      navigate("/apps");
    } catch (err: any) {
      toast.error(err?.message || "Could not uninstall app");
    }
  };

  if (loading) {
    return (
      <div className="space-y-6">
        <PageHeader title="App" backHref="#/apps" backLabel="Apps" />
        <Skeleton className="h-32 w-full rounded-xl" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  if (error || !app) {
    return (
      <div className="space-y-4">
        <PageHeader title="App" backHref="#/apps" backLabel="Apps" />
        <Alert variant="destructive">
          <AlertDescription>{error || "App not found."}</AlertDescription>
        </Alert>
      </div>
    );
  }

  const declared: any[] = Array.isArray(app.collections) ? app.collections : [];
  const usesAi =
    Array.isArray(app.scopes) &&
    app.scopes.some((s: string) => s === "ai:use" || s === "ai:vision");
  const usedCalls = aiPolicy?.usage_today?.call_count ?? 0;
  const defaultLimit =
    aiPolicy?.local_only || aiSettings?.mode === "local"
      ? (aiSettings?.default_daily_calls_local ?? 100)
      : (aiSettings?.default_daily_calls_cloud ?? 50);
  const effectiveLimit = aiPolicy?.daily_call_limit ?? defaultLimit;
  const totalTokens =
    (aiPolicy?.usage_today?.input_tokens ?? 0) + (aiPolicy?.usage_today?.output_tokens ?? 0);

  return (
    <div className="space-y-8">
      <PageHeader
        backHref="#/apps"
        backLabel="Apps"
        title={app.display_name}
        description={
          <span className="flex flex-wrap items-center gap-2">
            <span>{app.version ? `Version ${app.version}` : "Connected app"}</span>
            {app.remixed_from?.app_id && (
              <Badge variant="secondary">
                Remixed from {app.remixed_from.app_id}
                {app.remixed_from.version ? ` (${app.remixed_from.version})` : ""}
              </Badge>
            )}
          </span>
        }
        actions={
          <>
            {app.has_pages && app.url && (
              <Button asChild>
                <a href={app.url}>Open</a>
              </Button>
            )}
            {app.version && (
              <Button asChild variant="outline">
                <a href={`#/studio?mode=change&app=${encodeURIComponent(id)}`}>
                  <Sparkles className="mr-1.5 size-3.5" />
                  Customize with AI
                </a>
              </Button>
            )}
            {app.version && (
              <Button asChild variant="outline">
                <a href={`#/studio?mode=remix&source=installed&app=${encodeURIComponent(id)}`}>
                  Remix
                </a>
              </Button>
            )}
          </>
        }
      />

      {app.description && <p className="text-sm text-foreground">{app.description}</p>}

      {/* Files on disk */}
      {isAdmin && app.disk_path && (
        <section className="space-y-2.5">
          <h2 className="text-lg font-semibold tracking-tight">Files on disk</h2>
          <Card>
            <CardContent className="space-y-3 pt-5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <FolderOpen className="size-4 shrink-0 text-primary" />
                  <code className="truncate rounded bg-muted px-2 py-1 font-mono text-xs">
                    {app.disk_path}
                  </code>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onClick={async () => {
                      try {
                        await navigator.clipboard.writeText(app.disk_path);
                        toast.success("Copied app folder path");
                      } catch {
                        window.prompt("Copy path:", app.disk_path);
                      }
                    }}
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy path
                  </Button>
                  {app.disk_status?.modified_on_disk && (
                    <Button
                      type="button"
                      size="sm"
                      variant={app.disk_status?.manifest_changed ? "default" : "outline"}
                      disabled={
                        diskSyncState.phase === "checking" ||
                        diskSyncState.phase === "syncing" ||
                        Boolean(app.disk_status?.manifest_error)
                      }
                      onClick={handlePreviewSyncFromDisk}
                    >
                      <RefreshCw className="mr-1.5 size-3.5" />
                      {app.disk_status?.manifest_changed
                        ? "Review & sync manifest"
                        : "Save version snapshot"}
                    </Button>
                  )}
                </div>
              </div>

              {app.disk_status?.manifest_error ? (
                <Alert variant="destructive">
                  <AlertTriangle className="size-4" />
                  <AlertTitle>manifest.json on disk has an issue</AlertTitle>
                  <AlertDescription>{app.disk_status.manifest_error}</AlertDescription>
                </Alert>
              ) : app.disk_status?.manifest_changed ? (
                <Alert>
                  <AlertTitle>manifest.json was edited on disk</AlertTitle>
                  <AlertDescription>
                    Code edits are already live, but permission, schema, and handler changes in{" "}
                    <code className="font-mono text-xs">manifest.json</code> wait for your review.
                  </AlertDescription>
                </Alert>
              ) : app.disk_status?.modified_on_disk ? (
                <p className="text-xs text-muted-foreground">
                  Live edits on disk are active immediately (
                  {[
                    app.disk_status.added_files?.length
                      ? `${app.disk_status.added_files.length} added`
                      : "",
                    app.disk_status.modified_files?.length
                      ? `${app.disk_status.modified_files.length} modified`
                      : "",
                    app.disk_status.removed_files?.length
                      ? `${app.disk_status.removed_files.length} removed`
                      : "",
                  ]
                    .filter(Boolean)
                    .join(", ")}
                  ). Save a snapshot anytime to record a rollback version.
                </p>
              ) : (
                <p className="text-xs text-muted-foreground">
                  Point any coding agent or editor at this folder — edits to code files take effect
                  immediately. Live TypeScript types are in{" "}
                  <code className="font-mono">.homestead/homestead.d.ts</code>.
                </p>
              )}

              {diskSyncState.phase === "preview" && (
                <div className="space-y-3 rounded-lg border border-border bg-muted/30 p-3.5">
                  <div className="text-sm font-medium text-foreground">
                    Sync {diskSyncState.data.display_name} to version {diskSyncState.data.version}
                  </div>
                  {Array.isArray(diskSyncState.data.new_scopes) &&
                    diskSyncState.data.new_scopes.length > 0 && (
                      <div className="space-y-1 text-xs">
                        <div className="font-medium text-foreground">New permissions requested:</div>
                        <div className="flex flex-wrap gap-1.5">
                          {diskSyncState.data.new_scopes.map((s: string) => (
                            <Badge key={s} variant="secondary" className="font-mono text-[11px]">
                              {s}
                            </Badge>
                          ))}
                        </div>
                      </div>
                    )}
                  {Array.isArray(diskSyncState.data.review) &&
                    diskSyncState.data.review.length > 0 && (
                      <ul className="list-disc space-y-1 pl-5 text-xs text-muted-foreground">
                        {diskSyncState.data.review.map((n: any, idx: number) => (
                          <li key={idx}>{n.message}</li>
                        ))}
                      </ul>
                    )}
                  <div className="flex flex-wrap gap-2">
                    <Button type="button" size="sm" onClick={handleConfirmSyncFromDisk}>
                      Apply update
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => setDiskSyncState({ phase: "idle" })}
                    >
                      Cancel
                    </Button>
                  </div>
                </div>
              )}
            </CardContent>
          </Card>
        </section>
      )}

      {/* Permissions */}
      <section className="space-y-2.5">
        <h2 className="text-lg font-semibold tracking-tight">It can</h2>
        <Card>
          <CardContent className="pt-5">
            {Array.isArray(app.scopes) && app.scopes.length > 0 ? (
              <ul className="list-disc space-y-1.5 pl-5 text-sm">
                {app.scopes.map((s: string) => (
                  <li key={s}>
                    <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-xs">{s}</code>
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-sm text-muted-foreground">No permissions listed.</p>
            )}
          </CardContent>
        </Card>
      </section>

      {/* AI privacy & usage */}
      {isAdmin && usesAi && aiPolicy && (
        <section className="space-y-2.5">
          <h2 className="text-lg font-semibold tracking-tight">AI privacy &amp; usage</h2>
          <Card>
            <CardContent className="space-y-3 pt-5">
              <div className="flex items-start gap-3">
                <Checkbox
                  id="ai-local-only"
                  checked={Boolean(aiPolicy.local_only)}
                  onCheckedChange={(checked) => handleToggleLocalOnly(Boolean(checked))}
                  className="mt-0.5"
                />
                <Label htmlFor="ai-local-only" className="cursor-pointer space-y-1 font-normal">
                  <div className="text-sm font-medium text-foreground">
                    Keep AI on this computer only (local-only)
                  </div>
                  <div className="text-xs text-muted-foreground">
                    Blocks this app from ever using cloud AI models. If no local model is set up,
                    its AI requests will be refused instead of falling back to the cloud.
                  </div>
                </Label>
              </div>
              <p className="text-xs text-muted-foreground">
                Today&apos;s usage: {usedCalls} / {effectiveLimit} calls
                {totalTokens > 0 ? ` (${totalTokens.toLocaleString()} tokens)` : ""}
                {aiPolicyStatus && <span className="ml-2 text-foreground">{aiPolicyStatus}</span>}
              </p>
            </CardContent>
          </Card>
        </section>
      )}

      {/* Data & connections */}
      <section className="space-y-2.5">
        <h2 className="text-lg font-semibold tracking-tight">Data &amp; connections</h2>
        <Card>
          <CardContent className="space-y-5 pt-5">
            <div className="space-y-2">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-sm font-semibold text-foreground">
                  Collections this app defines
                </span>
                {app.schema_version && (
                  <Badge variant="secondary">Schema v{app.schema_version}</Badge>
                )}
              </div>
              {declared.length > 0 ? (
                <ul className="space-y-2 pl-5 list-disc text-sm">
                  {declared.map((c: any) => {
                    const fieldSummary = (c.fields || [])
                      .map((f: any) => `${f.name} (${formatKind(f)})`)
                      .join(", ");
                    return (
                      <li key={c.name}>
                        <span className="font-medium text-foreground">{c.name}</span>
                        {c.description ? ` — ${c.description}` : ""}
                        {fieldSummary && (
                          <div className="text-xs text-muted-foreground">
                            Fields: {fieldSummary}
                          </div>
                        )}
                      </li>
                    );
                  })}
                </ul>
              ) : (
                <p className="text-sm text-muted-foreground">
                  This app uses existing collections and doesn&apos;t define its own.
                </p>
              )}
            </div>

            <div className="space-y-2 border-t border-border pt-4">
              <p className="text-sm font-semibold text-foreground">Connected collections</p>
              {bindings.length > 0 ? (
                <div className="space-y-2.5">
                  {bindings.map((b: any) => (
                    <div
                      key={b.id}
                      className="flex flex-col gap-3 rounded-lg border border-border bg-muted/25 p-3 sm:flex-row sm:items-center sm:justify-between"
                    >
                      <BindingSummary appLabel={app.display_name} binding={b} />
                      <Button
                        type="button"
                        size="sm"
                        variant="destructive"
                        className="shrink-0"
                        onClick={() => handleUnlink(b)}
                      >
                        <Unlink className="mr-1.5 size-3.5" />
                        Unlink
                      </Button>
                    </div>
                  ))}
                </div>
              ) : (
                <p className="text-sm text-muted-foreground">No collection connections right now.</p>
              )}
            </div>
          </CardContent>
        </Card>
      </section>

      {/* Access & sharing */}
      {isAdmin && (
        <section className="space-y-2.5">
          <h2 className="flex items-center gap-2 text-lg font-semibold tracking-tight">
            <ShieldCheck className="size-4 text-primary" />
            Access &amp; sharing
          </h2>
          <Card>
            <CardContent className="space-y-5 pt-5">
              {/* Member default per collection */}
              {(() => {
                const targetNames = Array.from(
                  new Set([
                    ...bindings.map((b: any) => b.target_collection),
                    ...declared.map((c: any) => c.name),
                  ]),
                ).filter((n) => n && n !== "people" && collectionDefaults[n]);
                if (targetNames.length === 0) return null;
                return (
                  <div className="space-y-2">
                    <div className="text-sm font-semibold text-foreground">
                      Household member default
                    </div>
                    <p className="text-xs text-muted-foreground">
                      Admins always have full access. Control what other household members can do without an explicit grant.
                    </p>
                    <div className="space-y-2">
                      {targetNames.map((cname) => (
                        <div
                          key={cname}
                          className="flex items-center justify-between gap-3 rounded-lg border border-border bg-muted/20 px-3 py-2"
                        >
                          <span className="font-mono text-xs font-medium">{cname}</span>
                          <select
                            aria-label={`Member default for ${cname}`}
                            value={collectionDefaults[cname] || "write"}
                            onChange={(e) => handleMemberDefaultChange(cname, e.target.value)}
                            className="h-8 rounded-md border border-input bg-card px-2.5 text-xs text-foreground"
                          >
                            <option value="write">Full access (default)</option>
                            <option value="read">View only</option>
                            <option value="none">Explicit grants only</option>
                          </select>
                        </div>
                      ))}
                    </div>
                  </div>
                );
              })()}

              {/* Declared policy summary */}
              {app.access && (
                <div className="space-y-2 border-t border-border pt-4">
                  <div className="text-sm font-semibold text-foreground">Declared roles &amp; capabilities</div>
                  <div className="flex flex-wrap gap-1.5">
                    {Object.entries<any>(app.access.roles || {}).map(([rid, r]) => (
                      <Badge key={rid} variant="secondary">
                        {r.display_name || rid} ({rid})
                      </Badge>
                    ))}
                    {(app.access.capabilities || []).map((c: any) => (
                      <Badge key={c.id} variant="outline">
                        {c.display_name || c.id} (default: {c.default ? "allow" : "block"})
                      </Badge>
                    ))}
                  </div>
                </div>
              )}

              {/* Active grants */}
              <div className="space-y-2 border-t border-border pt-4">
                <div className="text-sm font-semibold text-foreground">Shared access grants</div>
                {grants.length === 0 ? (
                  <p className="text-sm text-muted-foreground">No grants for this app yet.</p>
                ) : (
                  <Table>
                    <TableBody>
                      {grants.map((g: any) => (
                        <TableRow key={g.id}>
                          <TableCell>
                            <div className="text-sm font-medium">{granteeLabel(g.grantee)}</div>
                            <div className="font-mono text-xs text-muted-foreground">{g.target}</div>
                          </TableCell>
                          <TableCell>
                            <div className="flex flex-wrap gap-1">
                              <Badge variant="secondary">{g.role}</Badge>
                              {Object.entries<boolean>(g.capabilities || {}).map(([k, v]) => (
                                <Badge key={k} variant={v ? "default" : "destructive"} className="text-[11px]">
                                  {k}: {v ? "allow" : "block"}
                                </Badge>
                              ))}
                            </div>
                          </TableCell>
                          <TableCell className="text-right">
                            <Button
                              size="sm"
                              variant="destructive"
                              onClick={async () => {
                                try {
                                  await api("DELETE", `grants/${encodeURIComponent(g.id)}`);
                                  toast.success("Grant revoked");
                                  await loadData();
                                } catch (err: any) {
                                  toast.error(err?.message || "Could not revoke grant");
                                }
                              }}
                            >
                              Revoke
                            </Button>
                          </TableCell>
                        </TableRow>
                      ))}
                    </TableBody>
                  </Table>
                )}

                <form onSubmit={handleSaveAppGrant} className="space-y-3 pt-2 max-w-md">
                  <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                    <div className="space-y-1">
                      <Label htmlFor="app-grant-grantee">Person or group</Label>
                      <select
                        id="app-grant-grantee"
                        value={grantGrantee}
                        onChange={(e) => setGrantGrantee(e.target.value)}
                        className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground"
                      >
                        <option value="">Choose…</option>
                        {groups.map((g: any) => (
                          <option key={g.id} value={`groups/${g.id}`}>
                            Group: {g.display_name}
                          </option>
                        ))}
                        {people.map((p: any) => (
                          <option key={p.id} value={`people/${p.id}`}>
                            {p.display_name} ({p.role})
                          </option>
                        ))}
                      </select>
                    </div>
                    <div className="space-y-1">
                      <Label htmlFor="app-grant-role">Role</Label>
                      <select
                        id="app-grant-role"
                        value={grantRole}
                        onChange={(e) => setGrantRole(e.target.value)}
                        className="flex h-9 w-full rounded-md border border-input bg-card px-3 py-1 text-sm text-foreground"
                      >
                        {(app.access?.roles
                          ? ["app_access", ...Object.keys(app.access.roles)]
                          : ["app_access", "read", "write"]
                        ).map((r) => (
                          <option key={r} value={r}>
                            {r}
                          </option>
                        ))}
                      </select>
                    </div>
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor="app-grant-target">Target (leave blank for app-level defaults)</Label>
                    <Input
                      id="app-grant-target"
                      value={grantTarget}
                      onChange={(e) => setGrantTarget(e.target.value)}
                      placeholder={`apps/${id} or albums/al-123`}
                    />
                  </div>
                  {Array.isArray(app.access?.capabilities) && app.access.capabilities.length > 0 && (
                    <div className="space-y-1.5">
                      <Label>Capability overrides</Label>
                      {app.access.capabilities.map((c: any) => (
                        <div key={c.id} className="flex items-center justify-between gap-2 text-sm">
                          <span>{c.display_name || c.id}</span>
                          <select
                            aria-label={c.display_name || c.id}
                            value={grantCaps[c.id] || "inherit"}
                            onChange={(e) =>
                              setGrantCaps((prev) => ({
                                ...prev,
                                [c.id]: e.target.value as "inherit" | "allow" | "deny",
                              }))
                            }
                            className="h-8 rounded-md border border-input bg-card px-2 text-xs text-foreground"
                          >
                            <option value="inherit">Inherit</option>
                            <option value="allow">Allow</option>
                            <option value="deny">Block</option>
                          </select>
                        </div>
                      ))}
                    </div>
                  )}
                  <Button type="submit" size="sm" disabled={grantBusy || !grantGrantee}>
                    {grantBusy ? "Saving…" : "Save grant"}
                  </Button>
                </form>
              </div>
            </CardContent>
          </Card>
        </section>
      )}

      {/* Versions */}
      {versions.length > 1 && (
        <section className="space-y-2.5">
          <h2 className="text-lg font-semibold tracking-tight">Versions</h2>
          <Card>
            <Table>
              <TableBody>
                {versions.map((v: any) => (
                  <TableRow key={v.version}>
                    <TableCell className="font-medium">{v.version}</TableCell>
                    <TableCell className="text-xs text-muted-foreground">
                      {when(v.install_time || v.create_time)}
                    </TableCell>
                    <TableCell className="text-right">
                      {v.version === app.version ? (
                        <Badge variant="secondary">Installed</Badge>
                      ) : (
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => handleRollback(v.version)}
                        >
                          Switch to this
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Card>
        </section>
      )}

      {/* Recent runs */}
      <section className="space-y-2.5">
        <h2 className="text-lg font-semibold tracking-tight">Recent runs</h2>
        {runs.length > 0 ? (
          <Card>
            <Table>
              <TableBody>
                {runs.slice(0, 20).map((r: any, idx: number) => {
                  const fixPrompt =
                    r.status === "failed"
                      ? `Fix the failing "${r.handler}" handler in ${id}.\nError: ${r.error || "unknown error"}${
                          Array.isArray(r.logs) && r.logs.length
                            ? `\nLogs:\n${r.logs.slice(0, 10).join("\n")}`
                            : ""
                        }`
                      : null;
                  const detailsText = [
                    r.error,
                    ...(r.logs || []),
                    r.result !== undefined ? JSON.stringify(r.result, null, 2) : "",
                  ]
                    .filter(Boolean)
                    .join("\n");

                  return (
                    <TableRow key={r.id || idx}>
                      <TableCell className="font-medium">{r.handler}</TableCell>
                      <TableCell>
                        <Badge variant={r.status === "failed" ? "destructive" : "secondary"}>
                          {r.status}
                        </Badge>
                      </TableCell>
                      <TableCell className="text-xs text-muted-foreground">
                        {words(r.event_type)} · {when(r.start_time)}
                      </TableCell>
                      <TableCell>
                        <div className="flex flex-wrap items-center justify-end gap-2">
                          {fixPrompt && (
                            <Button asChild size="sm" variant="outline">
                              <a
                                href={`#/studio?mode=change&app=${encodeURIComponent(id)}&prompt=${encodeURIComponent(fixPrompt)}`}
                              >
                                Fix with AI
                              </a>
                            </Button>
                          )}
                          <details className="text-xs">
                            <summary className="cursor-pointer font-medium text-muted-foreground hover:text-foreground">
                              Details
                            </summary>
                            <pre className="mt-2 max-w-md overflow-x-auto rounded-md bg-muted p-2.5 font-mono text-[11px] whitespace-pre-wrap">
                              {detailsText || "No details."}
                            </pre>
                          </details>
                        </div>
                      </TableCell>
                    </TableRow>
                  );
                })}
              </TableBody>
            </Table>
          </Card>
        ) : (
          <p className="text-sm text-muted-foreground">No runs yet.</p>
        )}
      </section>

      {/* 1-click Undo changes */}
      {isAdmin && (
        <section className="space-y-2.5">
          <h2 className="text-lg font-semibold tracking-tight">Undo changes</h2>
          <Card>
            <CardHeader className="pb-2">
              <CardTitle className="text-sm font-normal text-muted-foreground">
                Revert records created, edited, or deleted by {app.display_name}. You&apos;ll see
                what will change before anything is undone.
              </CardTitle>
            </CardHeader>
            <CardContent className="space-y-3">
              <div>
                <Button
                  type="button"
                  variant="outline"
                  disabled={undoState.phase === "checking" || undoState.phase === "undoing"}
                  onClick={handleStartUndo}
                >
                  <RotateCcw className="mr-1.5 size-4" />
                  Undo recent changes
                </Button>
              </div>

              {undoState.phase === "checking" && (
                <p className="text-sm text-muted-foreground">Checking changes from this app…</p>
              )}
              {undoState.phase === "empty" && (
                <p className="text-sm text-muted-foreground">
                  No changes from this app to undo.
                </p>
              )}
              {undoState.phase === "undoing" && (
                <p className="text-sm text-muted-foreground">Undoing changes…</p>
              )}
              {undoState.phase === "done" && (
                <Alert className="border-primary/25 bg-accent/50">
                  <AlertDescription className="text-foreground">
                    {undoState.message}
                  </AlertDescription>
                </Alert>
              )}
              {undoState.phase === "preview" && (() => {
                const records: string[] = Array.isArray(undoState.data.records)
                  ? undoState.data.records
                  : [];
                const shown = records.slice(0, 15);
                const extra = records.length - shown.length;
                return (
                  <Alert className="border-amber-500/40 bg-amber-500/10 text-amber-950 dark:text-amber-200">
                    <AlertTriangle className="size-4 text-amber-600 dark:text-amber-400" />
                    <AlertTitle>Ready to {undoSummary(undoState.data)}</AlertTitle>
                    <AlertDescription className="mt-1 space-y-2 text-amber-900/90 dark:text-amber-200/90">
                      <p>
                        This will {undoSummary(undoState.data)} touched by {app.display_name}. Every
                        undo step is saved in your Homestead&apos;s history.
                      </p>
                      {shown.length > 0 && (
                        <ul className="list-disc space-y-0.5 pl-4 text-xs">
                          {shown.map((rec) => (
                            <li key={rec}>
                              <code className="font-mono">{rec}</code>
                            </li>
                          ))}
                          {extra > 0 && <li className="opacity-80">…and {extra} more</li>}
                        </ul>
                      )}
                      <div className="flex flex-wrap gap-2 pt-1">
                        <Button
                          type="button"
                          size="sm"
                          variant="destructive"
                          onClick={handleConfirmUndo}
                        >
                          Confirm undo
                        </Button>
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          onClick={() => setUndoState({ phase: "idle" })}
                        >
                          Cancel
                        </Button>
                      </div>
                    </AlertDescription>
                  </Alert>
                );
              })()}
            </CardContent>
          </Card>
        </section>
      )}

      {/* Remove */}
      <section className="space-y-2.5">
        <h2 className="text-lg font-semibold tracking-tight">Remove</h2>
        <div className="flex flex-wrap gap-2">
          <Button type="button" variant="outline" onClick={handleExportData}>
            <Download className="mr-1.5 size-4" />
            Download its data
          </Button>
          <Button
            type="button"
            variant="destructive"
            onClick={() => handleUninstall("keep")}
          >
            <Trash2 className="mr-1.5 size-4" />
            Uninstall
          </Button>
          <Button
            type="button"
            variant="destructive"
            onClick={() => handleUninstall("delete")}
          >
            <Trash2 className="mr-1.5 size-4" />
            Uninstall and remove its data
          </Button>
        </div>
      </section>
    </div>
  );
}

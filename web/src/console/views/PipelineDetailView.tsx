import { useCallback, useEffect, useState } from "react";
import {
  ArrowLeft,
  CheckCircle2,
  Copy,
  Eye,
  KeyRound,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  Save,
  Trash2,
  Undo2,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { when } from "@/lib/format";
import { PageHeader } from "@/components/shared/page-header";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Alert, AlertDescription } from "@/components/ui/alert";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

export function PipelineDetailView({ id }: { id: string }) {
  const [loading, setLoading] = useState(true);
  const [pipeline, setPipeline] = useState<any>(null);
  const [source, setSource] = useState<any>(null);
  const [runs, setRuns] = useState<any[]>([]);
  const [failedItems, setFailedItems] = useState<any[]>([]);

  const [displayName, setDisplayName] = useState("");
  const [folderPath, setFolderPath] = useState("");
  const [config, setConfig] = useState<Record<string, any>>({});
  const [defaultTags, setDefaultTags] = useState("");
  const [enabled, setEnabled] = useState(false);

  // Write-only credentials state
  const [oauthClientId, setOauthClientId] = useState("");
  const [oauthClientSecret, setOauthClientSecret] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [basicUser, setBasicUser] = useState("");
  const [basicPass, setBasicPass] = useState("");
  const [dropKeyShown, setDropKeyShown] = useState<{ drop_key: string; endpoint: string } | null>(
    null,
  );
  const [oauthPending, setOauthPending] = useState(false);

  // Preview state
  const [previewing, setPreviewing] = useState(false);
  const [previewResult, setPreviewResult] = useState<any>(null);
  const [syncing, setSyncing] = useState(false);
  const [saving, setSaving] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const pl = await api<any>("GET", `pipelines/${id}`);
      const [src, runsRes, failedRes] = await Promise.all([
        api<any>("GET", `sources/${pl.source_id}`),
        api<{ results: any[] }>("GET", `pipelines/${id}/runs?limit=25`),
        api<{ results: any[] }>("GET", `pipelines/${id}/items?status=failed&limit=50`),
      ]);
      setPipeline(pl);
      setSource(src);
      setRuns(runsRes.results || []);
      setFailedItems(failedRes.results || []);
      setDisplayName(pl.display_name || "");
      setFolderPath(pl.folder_path || "");
      setConfig(pl.config || {});
      setDefaultTags(Array.isArray(pl.defaults?.tags) ? pl.defaults.tags.join(", ") : "");
      setEnabled(!!pl.enabled);
    } catch (e: any) {
      toast.error(e?.message || "Could not load pipeline");
    } finally {
      setLoading(false);
    }
  }, [id]);

  useEffect(() => {
    load();
  }, [load]);

  const saveConfig = async () => {
    setSaving(true);
    try {
      const tags = defaultTags
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      await api("PATCH", `pipelines/${id}`, {
        display_name: displayName.trim(),
        folder_path: folderPath.trim() || null,
        config,
        defaults: { ...(pipeline?.defaults || {}), tags },
        enabled,
      });
      toast.success("Pipeline settings saved");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not save settings");
    } finally {
      setSaving(false);
    }
  };

  const saveSecrets = async () => {
    const body: Record<string, any> = {};
    if (oauthClientId.trim()) body.oauth_client_id = oauthClientId.trim();
    if (oauthClientSecret.trim()) body.oauth_client_secret = oauthClientSecret.trim();
    if (apiKey.trim()) body.api_key = apiKey.trim();
    if (basicUser.trim()) body.basic_username = basicUser.trim();
    if (basicPass.trim()) body.basic_password = basicPass.trim();
    if (Object.keys(body).length === 0) {
      toast.error("Enter credentials to save");
      return;
    }
    try {
      await api("PATCH", `pipelines/${id}/secrets`, body);
      setOauthClientId("");
      setOauthClientSecret("");
      setApiKey("");
      setBasicUser("");
      setBasicPass("");
      toast.success("Credentials saved securely");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not save credentials");
    }
  };

  const startOAuth = async () => {
    try {
      const res = await api<{ authorize_url: string }>("POST", `pipelines/${id}:startOAuth`, {});
      setOauthPending(true);
      window.open(res.authorize_url, "_blank", "noopener,noreferrer");
      const poll = setInterval(async () => {
        try {
          const st = await api<any>("GET", `pipelines/${id}/oauth-status`);
          if (st.attempt?.state === "completed") {
            clearInterval(poll);
            setOauthPending(false);
            toast.success("OAuth account connected");
            load();
          } else if (st.attempt?.state === "failed") {
            clearInterval(poll);
            setOauthPending(false);
            toast.error(st.attempt?.error || "OAuth sign-in failed");
          }
        } catch {
          clearInterval(poll);
          setOauthPending(false);
        }
      }, 2000);
      setTimeout(() => clearInterval(poll), 300_000);
    } catch (e: any) {
      toast.error(e?.message || "Could not start OAuth");
    }
  };

  const disconnectOAuth = async () => {
    try {
      await api("POST", `pipelines/${id}:disconnectOAuth`, {});
      toast.success("Disconnected OAuth account");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not disconnect");
    }
  };

  const rotateDropKey = async () => {
    try {
      const res = await api<{ drop_key: string; endpoint: string }>(
        "POST",
        `pipelines/${id}:rotateDropKey`,
        {},
      );
      setDropKeyShown(res);
      toast.success("New write-only Drop Key created (copy it now)");
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not generate Drop Key");
    }
  };

  const runPreview = async () => {
    setPreviewing(true);
    try {
      const res = await api<any>("POST", `pipelines/${id}:preview`, { limit: 5 });
      setPreviewResult(res);
    } catch (e: any) {
      toast.error(e?.message || "Preview failed");
    } finally {
      setPreviewing(false);
    }
  };

  const syncNow = async () => {
    setSyncing(true);
    try {
      const run = await api<any>("POST", `pipelines/${id}:sync`, {});
      toast.success(
        `Sync finished: ${run.imported_count || 0} imported, ${run.updated_count || 0} updated, ${run.skipped_count || 0} skipped`,
      );
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Sync failed");
    } finally {
      setSyncing(false);
    }
  };

  const retryFailed = async () => {
    setSyncing(true);
    try {
      const run = await api<any>("POST", `pipelines/${id}:retryFailed`, {});
      toast.success(`Retried failed items: ${run.imported_count || 0} succeeded`);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Retry failed");
    } finally {
      setSyncing(false);
    }
  };

  const undoRun = async (runId: string) => {
    try {
      const res = await api<any>("POST", `pipelines/${id}/runs/${runId}:undo`, {});
      toast.success(`Undid import (${res.deleted || 0} records removed)`);
      await load();
    } catch (e: any) {
      toast.error(e?.message || "Could not undo run");
    }
  };

  const deletePipeline = async () => {
    if (!window.confirm(`Delete pipeline "${pipeline?.display_name}"? Imported documents stay intact.`)) {
      return;
    }
    try {
      await api("DELETE", `pipelines/${id}`);
      toast.success("Pipeline deleted");
      window.location.hash = "#/sources";
    } catch (e: any) {
      toast.error(e?.message || "Could not delete pipeline");
    }
  };

  if (loading || !pipeline || !source) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  const caps = source.manifest?.capabilities || {};
  const authKind = caps.auth?.kind || "none";

  return (
    <div className="space-y-6">
      <div className="flex items-center gap-2 text-sm text-muted-foreground">
        <a href="#/sources" className="inline-flex items-center gap-1 hover:text-foreground">
          <ArrowLeft className="h-4 w-4" /> All sources
        </a>
      </div>

      <PageHeader
        title={pipeline.display_name}
        description={`${source.display_name} → ${pipeline.target_app_id}/${pipeline.intake_handler_id}`}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <Button variant="outline" onClick={runPreview} disabled={previewing}>
              <Eye className="mr-1.5 h-4 w-4" />
              {previewing ? "Previewing…" : "Preview 5 items"}
            </Button>
            <Button onClick={syncNow} disabled={syncing}>
              <RefreshCw className={`mr-1.5 h-4 w-4 ${syncing ? "animate-spin" : ""}`} />
              Sync now
            </Button>
          </div>
        }
      />

      {/* Preview output */}
      {previewResult && (
        <Card className="border-primary/40">
          <CardHeader className="pb-2">
            <CardTitle className="text-base">Dry-run preview</CardTitle>
            <CardDescription>
              Nothing was written to your Homestead or saved to the sync cursor.
            </CardDescription>
          </CardHeader>
          <CardContent className="space-y-2">
            {previewResult.error && (
              <Alert variant="destructive">
                <AlertDescription>{previewResult.error}</AlertDescription>
              </Alert>
            )}
            {(previewResult.items || []).length === 0 && !previewResult.error ? (
              <p className="text-sm text-muted-foreground">
                No matching items found right now.
              </p>
            ) : (
              <div className="space-y-2">
                {(previewResult.items || []).map((it: any, idx: number) => (
                  <div
                    key={idx}
                    className="flex items-start justify-between rounded-lg border p-3 text-sm"
                  >
                    <div className="space-y-0.5">
                      <div className="font-medium">{it.title || it.external_id}</div>
                      <div className="text-xs text-muted-foreground">
                        kind: <span className="font-mono">{it.kind}</span> ·{" "}
                        {(it.blobs || []).length} file(s)
                        {it.data?.from ? ` · from ${it.data.from}` : ""}
                      </div>
                    </div>
                    <div className="flex flex-wrap gap-1">
                      {(it.hints?.tags || []).map((t: string) => (
                        <Badge key={t} variant="secondary" className="text-xs">
                          {t}
                        </Badge>
                      ))}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </CardContent>
        </Card>
      )}

      {/* Credentials / Connection Card */}
      {(authKind !== "none" || caps.webhook) && (
        <Card>
          <CardHeader>
            <div className="flex items-center justify-between">
              <div>
                <CardTitle className="text-base">Connection & credentials</CardTitle>
                <CardDescription>
                  Stored in a local 0600 secret file outside backups and never exposed to plugin JS.
                </CardDescription>
              </div>
              {pipeline.auth_status?.configured && (
                <Badge className="gap-1">
                  <CheckCircle2 className="h-3 w-3" /> Connected
                </Badge>
              )}
            </div>
          </CardHeader>
          <CardContent className="space-y-4">
            {authKind === "oauth2" && (
              <div className="space-y-4">
                <details className="rounded-lg border p-3 text-xs text-muted-foreground">
                  <summary className="cursor-pointer font-medium text-foreground">
                    How to get your personal Google OAuth Client ID (BYO OAuth)
                  </summary>
                  <ol className="mt-2 list-decimal space-y-1 pl-4">
                    <li>Open Google Cloud Console → APIs &amp; Services → enable the Gmail API.</li>
                    <li>
                      Configure the OAuth consent screen (External, Testing mode) and add your own
                      email as a Test User.
                    </li>
                    <li>
                      Create Credentials → OAuth client ID → Application type:{" "}
                      <strong>Desktop app</strong>.
                    </li>
                    <li>Paste the Client ID and Client Secret below, click Save, then click Connect.</li>
                  </ol>
                </details>
                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="space-y-1.5">
                    <Label>OAuth Client ID</Label>
                    <Input
                      placeholder={
                        pipeline.auth_status?.has_oauth_client ? "Saved (enter to replace)" : "xxx.apps.googleusercontent.com"
                      }
                      value={oauthClientId}
                      onChange={(e) => setOauthClientId(e.target.value)}
                    />
                  </div>
                  <div className="space-y-1.5">
                    <Label>OAuth Client Secret</Label>
                    <Input
                      type="password"
                      placeholder="GOCSPX-..."
                      value={oauthClientSecret}
                      onChange={(e) => setOauthClientSecret(e.target.value)}
                    />
                  </div>
                </div>
                <div className="flex flex-wrap items-center gap-2">
                  <Button variant="outline" size="sm" onClick={saveSecrets}>
                    <KeyRound className="mr-1.5 h-3.5 w-3.5" /> Save OAuth credentials
                  </Button>
                  <Button size="sm" onClick={startOAuth} disabled={oauthPending}>
                    {oauthPending ? "Waiting for browser sign-in…" : "Connect with Google"}
                  </Button>
                  {pipeline.auth_status?.connected && (
                    <Button variant="ghost" size="sm" onClick={disconnectOAuth}>
                      Disconnect
                    </Button>
                  )}
                </div>
              </div>
            )}

            {authKind === "api_key" && (
              <div className="flex items-end gap-2">
                <div className="flex-1 space-y-1.5">
                  <Label>API Key</Label>
                  <Input
                    type="password"
                    placeholder={pipeline.auth_status?.has_api_key ? "Saved (enter to replace)" : "Paste API key"}
                    value={apiKey}
                    onChange={(e) => setApiKey(e.target.value)}
                  />
                </div>
                <Button onClick={saveSecrets}>Save key</Button>
              </div>
            )}

            {authKind === "basic" && (
              <div className="grid gap-3 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <Label>Username</Label>
                  <Input value={basicUser} onChange={(e) => setBasicUser(e.target.value)} />
                </div>
                <div className="space-y-1.5">
                  <Label>Password</Label>
                  <Input
                    type="password"
                    value={basicPass}
                    onChange={(e) => setBasicPass(e.target.value)}
                  />
                </div>
                <div>
                  <Button onClick={saveSecrets}>Save credentials</Button>
                </div>
              </div>
            )}

            {caps.webhook && (
              <div className="space-y-3">
                <div className="flex items-center justify-between">
                  <div className="text-sm">
                    <div className="font-medium">Write-only Drop Key</div>
                    <div className="text-xs text-muted-foreground">
                      {pipeline.has_drop_key
                        ? "A Drop Key is active. Rotate to issue a new one."
                        : "Generate a write-only Drop Key for iOS Shortcuts, scanners, or curl."}
                    </div>
                  </div>
                  <Button size="sm" variant="outline" onClick={rotateDropKey}>
                    <KeyRound className="mr-1.5 h-3.5 w-3.5" />
                    {pipeline.has_drop_key ? "Rotate Drop Key" : "Generate Drop Key"}
                  </Button>
                </div>
                {dropKeyShown && (
                  <Alert>
                    <AlertDescription className="space-y-2 text-xs">
                      <div className="font-medium">Copy this Drop Key now—it will not be shown again:</div>
                      <div className="flex items-center gap-2 font-mono">
                        <code className="rounded bg-muted px-2 py-1">{dropKeyShown.drop_key}</code>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => {
                            navigator.clipboard?.writeText(dropKeyShown.drop_key);
                            toast.success("Copied Drop Key");
                          }}
                        >
                          <Copy className="h-3.5 w-3.5" />
                        </Button>
                      </div>
                      <pre className="overflow-x-auto rounded bg-muted p-2 font-mono text-[11px]">
{`curl -X POST "${dropKeyShown.endpoint}" \\
  -H "Authorization: Bearer ${dropKeyShown.drop_key}" \\
  -H "Content-Type: application/pdf" \\
  -H "X-File-Name: receipt.pdf" \\
  --data-binary @receipt.pdf`}
                      </pre>
                    </AlertDescription>
                  </Alert>
                )}
              </div>
            )}
          </CardContent>
        </Card>
      )}

      {/* Configuration Card */}
      <Card>
        <CardHeader>
          <CardTitle className="text-base">Settings</CardTitle>
        </CardHeader>
        <CardContent className="space-y-4">
          <div className="flex items-center justify-between rounded-lg border p-3">
            <div>
              <div className="text-sm font-medium">Automatic syncing</div>
              <div className="text-xs text-muted-foreground">
                Turn on after checking Dry-run preview above.
              </div>
            </div>
            <div className="flex items-center gap-2">
              {enabled ? <Play className="h-3.5 w-3.5 text-emerald-600" /> : <Pause className="h-3.5 w-3.5 text-muted-foreground" />}
              <Switch checked={enabled} onCheckedChange={setEnabled} />
            </div>
          </div>

          <div className="grid gap-4 sm:grid-cols-2">
            <div className="space-y-1.5">
              <Label>Pipeline name</Label>
              <Input value={displayName} onChange={(e) => setDisplayName(e.target.value)} />
            </div>
            <div className="space-y-1.5">
              <Label>Default tags (comma-separated)</Label>
              <Input value={defaultTags} onChange={(e) => setDefaultTags(e.target.value)} />
            </div>
          </div>

          {caps.fs && (
            <div className="space-y-1.5">
              <Label>Watched folder path</Label>
              <Input
                placeholder="/Users/you/Documents/Homestead Inbox"
                value={folderPath}
                onChange={(e) => setFolderPath(e.target.value)}
              />
            </div>
          )}

          {(source.manifest?.config || []).map((field: any) => (
            <div key={field.name} className="space-y-1.5">
              <Label>{field.label || field.name}</Label>
              {field.description && (
                <p className="text-xs text-muted-foreground">{field.description}</p>
              )}
              {field.kind === "bool" ? (
                <Switch
                  checked={!!config[field.name]}
                  onCheckedChange={(v) => setConfig((prev) => ({ ...prev, [field.name]: v }))}
                />
              ) : field.kind === "enum" ? (
                <Select
                  value={String(config[field.name] ?? field.default ?? "")}
                  onValueChange={(v) => setConfig((prev) => ({ ...prev, [field.name]: v }))}
                >
                  <SelectTrigger>
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {(field.values || []).map((v: string) => (
                      <SelectItem key={v} value={v}>
                        {v}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              ) : field.kind === "number" ? (
                <Input
                  type="number"
                  value={String(config[field.name] ?? field.default ?? "")}
                  onChange={(e) =>
                    setConfig((prev) => ({ ...prev, [field.name]: Number(e.target.value) }))
                  }
                />
              ) : field.kind === "string_list" ? (
                <Input
                  value={
                    Array.isArray(config[field.name]) ? config[field.name].join(", ") : ""
                  }
                  onChange={(e) =>
                    setConfig((prev) => ({
                      ...prev,
                      [field.name]: e.target.value
                        .split(",")
                        .map((s) => s.trim())
                        .filter(Boolean),
                    }))
                  }
                />
              ) : (
                <Input
                  value={String(config[field.name] ?? "")}
                  onChange={(e) =>
                    setConfig((prev) => ({ ...prev, [field.name]: e.target.value }))
                  }
                />
              )}
            </div>
          ))}

          <div className="flex items-center justify-between pt-2">
            <Button variant="ghost" className="text-destructive" onClick={deletePipeline}>
              <Trash2 className="mr-1.5 h-4 w-4" /> Delete pipeline
            </Button>
            <Button onClick={saveConfig} disabled={saving}>
              <Save className="mr-1.5 h-4 w-4" /> {saving ? "Saving…" : "Save changes"}
            </Button>
          </div>
        </CardContent>
      </Card>

      {/* Run History & Failed Items */}
      <Card>
        <CardHeader className="flex flex-row items-center justify-between">
          <div>
            <CardTitle className="text-base">Sync history</CardTitle>
            <CardDescription>
              Every import batch can be inspected or reversed with 1-click Undo.
            </CardDescription>
          </div>
          {failedItems.length > 0 && (
            <Button size="sm" variant="outline" onClick={retryFailed} disabled={syncing}>
              <RotateCcw className="mr-1.5 h-3.5 w-3.5" />
              Retry {failedItems.length} failed
            </Button>
          )}
        </CardHeader>
        <CardContent className="space-y-2">
          {runs.length === 0 ? (
            <p className="text-sm text-muted-foreground">No sync runs yet.</p>
          ) : (
            runs.map((r) => (
              <div
                key={r.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border p-3 text-sm"
              >
                <div className="space-y-0.5">
                  <div className="flex items-center gap-2">
                    <Badge
                      variant={
                        r.state === "failed"
                          ? "destructive"
                          : r.state === "undone"
                            ? "secondary"
                            : "outline"
                      }
                    >
                      {r.state}
                    </Badge>
                    <span className="text-xs text-muted-foreground">
                      {r.trigger_kind} · {when(r.started_time)}
                    </span>
                  </div>
                  <div className="text-xs text-muted-foreground">
                    {r.imported_count} imported · {r.updated_count} updated · {r.skipped_count}{" "}
                    skipped
                    {r.failed_count > 0 ? ` · ${r.failed_count} failed` : ""}
                  </div>
                  {r.error && <div className="text-xs text-destructive">{r.error}</div>}
                </div>
                {r.state !== "undone" && (r.created_records || []).length > 0 && (
                  <Button size="sm" variant="ghost" onClick={() => undoRun(r.id)}>
                    <Undo2 className="mr-1.5 h-3.5 w-3.5" /> Undo import
                  </Button>
                )}
              </div>
            ))
          )}
        </CardContent>
      </Card>
    </div>
  );
}

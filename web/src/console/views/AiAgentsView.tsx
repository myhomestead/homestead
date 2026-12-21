import { useCallback, useEffect, useState } from "react";
import {
  Bot,
  Check,
  Code2,
  Copy,
  Cpu,
  ExternalLink,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title, when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { PageHeader } from "@/components/shared/page-header";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";

type GrantLevel = "none" | "read" | "write";

async function copyText(text: string, msg = "Copied to clipboard") {
  try {
    await navigator.clipboard.writeText(text);
    toast.success(msg);
  } catch {
    window.prompt("Copy this:", text);
  }
}

function connectionLevels(conn: any, collections: string[]): Record<string, GrantLevel> {
  const out: Record<string, GrantLevel> = {};
  const reads = new Set<string>(conn.read_scopes || []);
  const writes = new Set<string>(conn.write_scopes || []);
  for (const c of collections) {
    if (writes.has(`${c}:write`)) out[c] = "write";
    else if (reads.has(`${c}:read`)) out[c] = "read";
    else out[c] = "none";
  }
  return out;
}

function ConnectionCard({
  conn,
  collections,
  onChanged,
}: {
  conn: any;
  collections: string[];
  onChanged: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [levels, setLevels] = useState<Record<string, GrantLevel>>(() =>
    connectionLevels(conn, collections),
  );
  const [blobsRead, setBlobsRead] = useState(Boolean(conn.blobs_read));
  const [includeBuilder, setIncludeBuilder] = useState(conn.include_builder !== false);
  const [saving, setSaving] = useState(false);

  const save = async () => {
    setSaving(true);
    try {
      const read: string[] = [];
      const write: string[] = [];
      for (const c of collections) {
        const l = levels[c] || "none";
        if (l === "read") read.push(c);
        else if (l === "write") write.push(c);
      }
      await api("PATCH", `agent-connections/${encodeURIComponent(conn.id)}`, {
        read,
        write,
        blobs_read: blobsRead,
        include_builder: includeBuilder,
        read_seconds: null,
      });
      toast.success(`Updated permissions for ${conn.client_name}`);
      setEditing(false);
      onChanged();
    } catch (err: any) {
      toast.error(err?.message || "Could not update permissions");
    } finally {
      setSaving(false);
    }
  };

  const disconnect = async () => {
    try {
      await api("DELETE", `agent-connections/${encodeURIComponent(conn.id)}`);
      toast.success(`Disconnected ${conn.client_name}`);
      onChanged();
    } catch (err: any) {
      toast.error(err?.message || "Could not disconnect");
    }
  };

  const activeGrants = collections
    .map((c) => ({ c, lvl: connectionLevels(conn, collections)[c] }))
    .filter((x) => x.lvl !== "none");

  return (
    <div className="rounded-xl border border-border bg-card p-4 space-y-3">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="font-semibold text-sm text-foreground">{conn.client_name}</span>
            <Badge variant={conn.kind === "agent" ? "secondary" : "outline"} className="text-[11px]">
              {conn.kind === "agent" ? "MCP Assistant" : "Connected App"}
            </Badge>
            {conn.include_builder !== false && conn.kind === "agent" && (
              <Badge variant="outline" className="text-[11px]">
                Builder
              </Badge>
            )}
            {conn.blobs_read && (
              <Badge variant="outline" className="text-[11px]">
                Files
              </Badge>
            )}
          </div>
          <p className="text-xs text-muted-foreground">
            Connected {when(conn.create_time)}
            {conn.last_used_time ? ` · Last used ${when(conn.last_used_time)}` : ""}
            {conn.read_until ? ` · Data grant expires ${when(conn.read_until)}` : " · Persistent grant"}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {conn.kind === "agent" && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              onClick={() => {
                setLevels(connectionLevels(conn, collections));
                setBlobsRead(Boolean(conn.blobs_read));
                setIncludeBuilder(conn.include_builder !== false);
                setEditing((v) => !v);
              }}
            >
              {editing ? "Cancel" : "Permissions"}
            </Button>
          )}
          <Button type="button" size="sm" variant="ghost" onClick={disconnect}>
            <Trash2 className="size-3.5 text-destructive" />
          </Button>
        </div>
      </div>

      {!editing && conn.kind === "agent" && (
        <div className="flex flex-wrap gap-1.5">
          {activeGrants.length === 0 ? (
            <span className="text-xs text-muted-foreground">
              Sandbox/builder only — no live household collection access granted.
            </span>
          ) : (
            activeGrants.map(({ c, lvl }) => (
              <Badge
                key={c}
                variant={lvl === "write" ? "default" : "secondary"}
                className="text-[11px] font-normal"
              >
                {title(c)}: {lvl}
              </Badge>
            ))
          )}
        </div>
      )}

      {editing && (
        <div className="space-y-3 rounded-lg border border-border bg-muted/25 p-3">
          <div className="flex flex-wrap gap-4">
            <label className="flex items-center gap-2 text-xs">
              <Checkbox
                checked={includeBuilder}
                onCheckedChange={(v) => setIncludeBuilder(Boolean(v))}
              />
              <span>App builder &amp; schema tools</span>
            </label>
            <label className="flex items-center gap-2 text-xs">
              <Checkbox checked={blobsRead} onCheckedChange={(v) => setBlobsRead(Boolean(v))} />
              <span>Read attached files (read_blob)</span>
            </label>
          </div>
          <div className="divide-y divide-border rounded-md border border-border bg-background">
            {collections.map((c) => (
              <div key={c} className="flex items-center justify-between gap-2 px-3 py-1.5 text-xs">
                <span className="font-medium text-foreground">{title(c)}</span>
                <Select
                  value={levels[c] || "none"}
                  onValueChange={(v) => setLevels((prev) => ({ ...prev, [c]: v as GrantLevel }))}
                >
                  <SelectTrigger className="h-7 w-36 text-xs">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectItem value="none">No access</SelectItem>
                    <SelectItem value="read">Read only</SelectItem>
                    <SelectItem value="write">Direct write</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            ))}
          </div>
          <div className="flex justify-end">
            <Button type="button" size="sm" disabled={saving} onClick={save}>
              <Save className="mr-1.5 size-3.5" />
              {saving ? "Saving…" : "Save permissions"}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

export function AiAgentsView({ query }: { query?: string }) {
  const { homestead, types } = useHomestead();
  const params = new URLSearchParams(query || "");
  const routeMode = params.get("mode") || "";
  const routeApp = params.get("app") || "";
  const routeSource = params.get("source") || "installed";
  const routePrompt = params.get("prompt") || "";
  const routeTab = params.get("tab") || "";
  const hasBuildContext = Boolean(routeMode || routeApp || routePrompt || routeTab === "build");

  const [activeTab, setActiveTab] = useState(hasBuildContext ? "backend" : "assistants");
  const [loading, setLoading] = useState(true);
  const [connections, setConnections] = useState<any[]>([]);
  const [connectionError, setConnectionError] = useState("");
  const [agentClients, setAgentClients] = useState<any[]>([]);
  const [clientError, setClientError] = useState("");
  const [aiSettings, setAiSettings] = useState<any>(null);
  const [detected, setDetected] = useState<any[]>([]);
  const [backendKit, setBackendKit] = useState<any>(null);
  const [targetApp, setTargetApp] = useState<any>(null);

  // In-app AI form state
  const [aiMode, setAiMode] = useState("off");
  const [localUrl, setLocalUrl] = useState("http://127.0.0.1:11434");
  const [cloudKind, setCloudKind] = useState("anthropic");
  const [cloudKey, setCloudKey] = useState("");
  const [fastModel, setFastModel] = useState("");
  const [visionModel, setVisionModel] = useState("");
  const [savingAi, setSavingAi] = useState(false);

  useEffect(() => {
    if (hasBuildContext) {
      setActiveTab("backend");
    }
  }, [hasBuildContext, routeApp, routeMode]);

  const load = useCallback(async () => {
    const [conns, aiRes, modelsRes, appRes, clients] = await Promise.all([
      api<{ results?: any[] }>("GET", "agent-connections").then((result) => { setConnectionError(""); return result; }).catch((error) => { setConnectionError(error?.message || "Could not load connections"); return null; }),
      api<any>("GET", "homestead/ai-settings").catch(() => null),
      api<any>("GET", "homestead/ai-models").catch(() => ({ providers: [] })),
      routeApp && routeSource !== "registry"
        ? api<any>("GET", `apps/${encodeURIComponent(routeApp)}`).catch(() => null)
        : Promise.resolve(null),
      api<{ results?: any[] }>("GET", "apps").then((result) => { setClientError(""); return result; }).catch((error) => { setClientError(error?.message || "Could not load agent credentials"); return null; }),
    ]);
    setConnections(conns?.results || []);
    setAgentClients((clients?.results || []).filter((client) => client.client_kind === "agent"));
    setTargetApp(appRes);
    if (aiRes) {
      setAiSettings(aiRes);
      setAiMode(aiRes.mode || "off");
      if (aiRes.local_provider?.base_url) setLocalUrl(aiRes.local_provider.base_url);
      if (aiRes.cloud_provider?.kind) setCloudKind(aiRes.cloud_provider.kind);
      setFastModel(aiRes.tiers?.fast?.model || "");
      setVisionModel(aiRes.tiers?.vision?.model || "");
    }
    setDetected(modelsRes?.providers || []);
    setBackendKit(null);
    setLoading(false);
  }, [routeApp, routeSource]);

  useEffect(() => {
    load();
  }, [load]);

  const origin = (homestead?.origin as string) || window.location.origin;
  const mcpUrl = `${origin.replace(/\/$/, "")}/mcp`;
  const collectionNames = types.map((t) => t.name);

  const saveAiSettings = async () => {
    setSavingAi(true);
    try {
      const providerForTier = aiMode === "cloud" ? "cloud" : "local";
      const payload: Record<string, unknown> = {
        mode: aiMode,
        local_provider: {
          kind: localUrl.includes("1234") ? "lm_studio" : "ollama",
          base_url: localUrl.trim(),
        },
        tiers: {
          fast: { provider: providerForTier, model: fastModel.trim() },
          smart: { provider: providerForTier, model: fastModel.trim() },
          vision: { provider: providerForTier, model: (visionModel || fastModel).trim() },
        },
      };
      if (aiMode === "cloud" || aiMode === "hybrid") {
        payload.cloud_provider = {
          kind: cloudKind,
          auth_mode: "api_key",
          ...(cloudKey.trim() ? { api_key: cloudKey.trim() } : {}),
        };
      }
      await api("PATCH", "homestead/ai-settings", payload);
      setCloudKey("");
      toast.success("Saved AI settings");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not save AI settings");
    } finally {
      setSavingAi(false);
    }
  };

  const applyDetected = (provider: any) => {
    setAiMode("local");
    setLocalUrl(provider.base_url || "http://127.0.0.1:11434");
    const first = provider.models?.[0]?.name || "";
    const vis = provider.models?.find((m: any) => m.vision)?.name || first;
    setFastModel(first);
    setVisionModel(vis);
    toast.success(`Selected ${provider.name} — click Save to activate`);
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  const contextualPrompt = routeApp
    ? [
        routePrompt
          ? routePrompt
          : routeMode === "remix"
            ? `Remix the Homestead app "${routeApp}" (${routeSource === "registry" ? "from the Homestead registry" : "currently installed on my Homestead"}) into a customized version for my household.`
            : `Customize the installed Homestead app "${routeApp}" on my Homestead.`,
        "",
        `Use the connected Homestead MCP server (${mcpUrl}):`,
        routeSource === "registry"
          ? `1. Call get_registry_app_files(id: "${routeApp}") and read_docs(topic: "guide").`
          : `1. Call get_app_files(id: "${routeApp}") and read_docs(topic: "guide").`,
        "2. Create an isolated sandbox with create_sandbox(), install your changes with sandbox_install() / sandbox_patch_files(), and verify every page with sandbox_preview() and API/hook flow with sandbox_call().",
        "3. Run validate_app() and make sure there are zero security warnings before I deploy.",
        targetApp?.disk_path
          ? `4. Or edit files directly in ${targetApp.disk_path} — Homestead compiles .tsx/.ts live on refresh.`
          : `4. Or work locally with the CLI: homestead pull ${routeApp} && cd ${routeApp} && homestead dev`,
      ].join("\n")
    : backendKit?.prompt || "";

  return (
    <div className="space-y-6">
      <PageHeader
        title="Agents"
        description="Connect agents and manage their access."
      />

      <Tabs value={activeTab} onValueChange={setActiveTab} className="space-y-4">
        <TabsList>
          <TabsTrigger value="assistants" className="gap-1.5">
            <Bot className="size-3.5" />
            Assistants (MCP)
          </TabsTrigger>
          <TabsTrigger value="backend" className="gap-1.5">
            <Code2 className="size-3.5" />
            Build &amp; Remix
          </TabsTrigger>
          <TabsTrigger value="in-app" className="gap-1.5">
            <Cpu className="size-3.5" />
            In-App AI
          </TabsTrigger>
        </TabsList>

        {/* Tab 1: Connected AI Assistants */}
        <TabsContent value="assistants" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Connect an AI Assistant</CardTitle>
              <CardDescription>
                Connect an assistant through MCP and choose its permissions.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              <div className="flex flex-wrap items-center gap-2">
                <code className="rounded-md border border-border bg-muted/50 px-2.5 py-1.5 text-xs">
                  {mcpUrl}
                </code>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() => copyText(mcpUrl, "MCP URL copied")}
                >
                  <Copy className="mr-1.5 size-3.5" />
                  Copy MCP URL
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  onClick={() =>
                    copyText(
                      `claude mcp add --transport http homestead ${mcpUrl}`,
                      "Claude Code command copied",
                    )
                  }
                >
                  <Copy className="mr-1.5 size-3.5" />
                  Copy Claude Code command
                </Button>
              </div>
              {mcpUrl.startsWith("http://localhost") && (
                <p className="text-xs text-muted-foreground">
                  Local clients can use this address. Remote clients need an HTTPS origin or tunnel.
                </p>
              )}
            </CardContent>
          </Card>

          <div className="space-y-3">
            <div className="flex items-center justify-between"><h2 className="text-sm font-semibold">Agent credentials</h2><a href="#/tokens" className="text-sm text-primary hover:underline">Manage credentials →</a></div>
            <p className="text-xs text-muted-foreground">Agent clients with scoped tokens. Credentials do not indicate an active session.</p>
            {clientError ? <p role="alert" className="text-sm text-destructive">Could not load agent credentials: {clientError} <button className="underline" onClick={load}>Try again</button></p> : agentClients.length === 0 ? <Card><CardContent className="py-6 text-sm text-muted-foreground">No agent credentials yet.</CardContent></Card> : agentClients.map((client) => <Card key={client.id}><CardContent className="space-y-2 py-4"><div className="flex flex-wrap items-center gap-2"><span className="font-medium">{client.display_name || client.id}</span><Badge variant="outline">Agent credential</Badge><code className="text-xs text-muted-foreground">apps/{client.id}</code></div><div className="flex flex-wrap gap-1.5">{(client.scopes || []).map((scope: string) => <Badge variant="secondary" key={scope}>{scope}</Badge>)}</div><p className="text-xs text-muted-foreground">Scopes are an upper bound; policies, grants, and hooks also apply.</p></CardContent></Card>)}
          </div>
          <div className="space-y-3">
            <h2 className="text-sm font-semibold text-foreground">
              Authorized connections {!connectionError && `(${connections.length})`}
            </h2>
            {connectionError ? (
              <p role="alert" className="text-sm text-destructive">Could not load connections: {connectionError} <button className="underline" onClick={load}>Try again</button></p>
            ) : connections.length === 0 ? (
              <Card className="border-dashed">
                <CardContent className="py-8 text-center text-sm text-muted-foreground">
                  No authorized connections yet.
                </CardContent>
              </Card>
            ) : (
              connections.map((c) => (
                <ConnectionCard
                  key={c.id}
                  conn={c}
                  collections={collectionNames}
                  onChanged={load}
                />
              ))
            )}
          </div>
        </TabsContent>

        {/* Tab 2: Build & Remix Kit */}
        <TabsContent value="backend" className="space-y-4">
          {routeApp && (
            <Card className="border-primary/35 bg-accent/25">
              <CardHeader className="pb-3">
                <CardTitle className="text-base">
                  {routeMode === "remix" ? `Remix "${routeApp}"` : `Customize "${routeApp}"`}
                </CardTitle>
                <CardDescription>
                  Edit the app, test a local copy, or use the prompt with your assistant.
                </CardDescription>
              </CardHeader>
              <CardContent className="space-y-4">
                {targetApp?.disk_path && (
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-card px-3 py-2">
                    <div className="min-w-0">
                      <div className="text-[11px] font-medium text-muted-foreground">
                        Live on-disk folder (edits compile automatically on refresh)
                      </div>
                      <code className="block truncate font-mono text-xs text-foreground">
                        {targetApp.disk_path}
                      </code>
                    </div>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => copyText(targetApp.disk_path, "App folder path copied")}
                    >
                      <Copy className="mr-1.5 size-3.5" />
                      Copy path
                    </Button>
                  </div>
                )}

                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    onClick={() => copyText(contextualPrompt, `Copied prompt for ${routeApp}`)}
                  >
                    <Copy className="mr-1.5 size-4" />
                    Copy {routeMode === "remix" ? "Remix" : "Customize"} Prompt
                  </Button>
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() =>
                      copyText(
                        `homestead pull ${routeApp} && cd ${routeApp} && homestead dev`,
                        "CLI command copied",
                      )
                    }
                  >
                    <Copy className="mr-1.5 size-3.5" />
                    Copy CLI pull &amp; dev
                  </Button>
                </div>

                <pre className="max-h-56 overflow-auto rounded-lg border border-border bg-card/80 p-3 font-mono text-xs whitespace-pre-wrap text-muted-foreground">
                  {contextualPrompt}
                </pre>
              </CardContent>
            </Card>
          )}

          <Card>
            <CardHeader>
              <CardTitle className="text-base">Build on Homestead as Your Personal Backend</CardTitle>
              <CardDescription>
                Use your schema with an assistant or scaffold an app from the terminal.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  onClick={() =>
                    copyText(backendKit?.prompt || "", "Backend prompt copied — paste into your AI IDE")
                  }
                  disabled={!backendKit?.prompt}
                >
                  <Copy className="mr-1.5 size-4" />
                  Copy Backend Prompt
                </Button>
                <Button asChild variant="outline">
                  <a
                    href={backendKit?.typescript_url || "/_homestead/homestead.d.ts"}
                    target="_blank"
                    rel="noreferrer"
                  >
                    <ExternalLink className="mr-1.5 size-4" />
                    Open live homestead.d.ts
                  </a>
                </Button>
              </div>

              <div className="space-y-1.5">
                <Label className="text-xs text-muted-foreground">
                  Zero-build React + TypeScript CLI loop (compiled in Rust — no Node or Vite needed)
                </Label>
                <pre className="overflow-x-auto rounded-lg border border-border bg-muted/40 p-3 font-mono text-xs text-foreground">
{`homestead login --hub ${origin}
homestead new my-app --template react
cd my-app && homestead dev   # live isolated sandbox with sample data
homestead deploy`}
                </pre>
              </div>

              {backendKit?.prompt && (
                <div className="space-y-1.5">
                  <Label className="text-xs text-muted-foreground">Live schema prompt preview</Label>
                  <pre className="max-h-72 overflow-auto rounded-lg border border-border bg-muted/30 p-3 font-mono text-xs whitespace-pre-wrap text-muted-foreground">
                    {backendKit.prompt}
                  </pre>
                </div>
              )}
            </CardContent>
          </Card>
        </TabsContent>

        {/* Tab 3: In-App Runtime AI (homestead.ai) */}
        <TabsContent value="in-app" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">In-App AI (homestead.ai)</CardTitle>
              <CardDescription>
                Configure providers, local-only access, and daily budgets.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              {detected.length > 0 && (
                <Alert className="border-primary/25 bg-accent/40">
                  <AlertDescription className="flex flex-wrap items-center justify-between gap-2 text-xs">
                    <span>
                      Detected local AI on this computer:{" "}
                      <strong>{detected.map((d) => d.name).join(", ")}</strong> (free, 100% private).
                    </span>
                    <div className="flex gap-1.5">
                      {detected.map((d) => (
                        <Button
                          key={d.name}
                          type="button"
                          size="sm"
                          variant="secondary"
                          className="h-7 text-xs"
                          onClick={() => applyDetected(d)}
                        >
                          <Check className="mr-1 size-3" />
                          Use {d.name}
                        </Button>
                      ))}
                    </div>
                  </AlertDescription>
                </Alert>
              )}

              <div className="grid gap-4 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <Label>Mode</Label>
                  <Select value={aiMode} onValueChange={setAiMode}>
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="off">Off (manual / rules only)</SelectItem>
                      <SelectItem value="local">Local only (Ollama / LM Studio — private)</SelectItem>
                      <SelectItem value="cloud">Cloud API key (Anthropic / OpenAI / Gemini)</SelectItem>
                      <SelectItem value="hybrid">Hybrid (Local fast + Cloud smart/vision)</SelectItem>
                    </SelectContent>
                  </Select>
                </div>

                {(aiMode === "local" || aiMode === "hybrid") && (
                  <div className="space-y-1.5">
                    <Label>Local server URL</Label>
                    <Input value={localUrl} onChange={(e) => setLocalUrl(e.target.value)} />
                  </div>
                )}

                {(aiMode === "cloud" || aiMode === "hybrid") && (
                  <>
                    <div className="space-y-1.5">
                      <Label>Cloud provider</Label>
                      <Select value={cloudKind} onValueChange={setCloudKind}>
                        <SelectTrigger>
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="anthropic">Anthropic (Claude)</SelectItem>
                          <SelectItem value="openai">OpenAI</SelectItem>
                          <SelectItem value="gemini">Google Gemini</SelectItem>
                        </SelectContent>
                      </Select>
                    </div>
                    <div className="space-y-1.5">
                      <Label>
                        API key{" "}
                        {aiSettings?.configured_key_providers?.includes(cloudKind)
                          ? "(saved — leave blank to keep)"
                          : ""}
                      </Label>
                      <Input
                        type="password"
                        value={cloudKey}
                        onChange={(e) => setCloudKey(e.target.value)}
                        placeholder="sk-..."
                      />
                    </div>
                  </>
                )}

                {aiMode !== "off" && (
                  <>
                    <div className="space-y-1.5">
                      <Label>Fast / General model</Label>
                      <Input
                        value={fastModel}
                        onChange={(e) => setFastModel(e.target.value)}
                        placeholder="e.g. llama3.2 or claude-haiku-4-5"
                      />
                    </div>
                    <div className="space-y-1.5">
                      <Label>Vision model (receipts &amp; PDFs)</Label>
                      <Input
                        value={visionModel}
                        onChange={(e) => setVisionModel(e.target.value)}
                        placeholder="e.g. llama3.2-vision or claude-sonnet-4-5"
                      />
                    </div>
                  </>
                )}
              </div>

              <div className="flex flex-wrap gap-2">
                <Button type="button" disabled={savingAi} onClick={saveAiSettings}>
                  <Save className="mr-1.5 size-4" />
                  {savingAi ? "Saving…" : "Save AI settings"}
                </Button>
                <Button type="button" variant="outline" onClick={load}>
                  <RefreshCw className="mr-1.5 size-4" />
                  Rescan local models
                </Button>
              </div>
            </CardContent>
          </Card>
        </TabsContent>
      </Tabs>
    </div>
  );
}

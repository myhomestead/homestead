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

type GrantLevel = "none" | "read" | "propose" | "write";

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
  const proposes = new Set<string>(conn.propose_scopes || []);
  const writes = new Set<string>(conn.write_scopes || []);
  for (const c of collections) {
    if (writes.has(`${c}:write`)) out[c] = "write";
    else if (proposes.has(`${c}:propose`)) out[c] = "propose";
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
      const propose: string[] = [];
      const write: string[] = [];
      for (const c of collections) {
        const l = levels[c] || "none";
        if (l === "read") read.push(c);
        else if (l === "propose") propose.push(c);
        else if (l === "write") write.push(c);
      }
      await api("PATCH", `agent-connections/${encodeURIComponent(conn.id)}`, {
        read,
        propose,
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
    <Card>
      <CardContent className="flex flex-col gap-3 py-4">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm font-semibold text-foreground">{conn.client_name}</span>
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
            <Button
              type="button"
              size="icon"
              variant="ghost"
              className="size-8 text-muted-foreground hover:text-destructive"
              aria-label={`Disconnect ${conn.client_name}`}
              onClick={disconnect}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        </div>

      {!editing && conn.kind === "agent" && (
        <div className="flex flex-wrap gap-1.5">
          {activeGrants.length === 0 ? (
            <span className="text-xs text-muted-foreground">
              Schema tools only — no collection data access granted.
            </span>
          ) : (
            activeGrants.map(({ c, lvl }) => (
              <Badge
                key={c}
                variant={lvl === "write" ? "default" : lvl === "propose" ? "outline" : "secondary"}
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
              <span>Schema &amp; discovery tools</span>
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
                    <SelectItem value="propose">Propose only</SelectItem>
                    <SelectItem value="write">Direct write</SelectItem>
                  </SelectContent>
                </Select>
              </div>
            ))}
          </div>
          <div className="flex justify-end">
            <Button type="button" size="sm" disabled={saving} onClick={save}>
              <Save data-icon="inline-start" />
              {saving ? "Saving…" : "Save permissions"}
            </Button>
          </div>
        </div>
      )}
      </CardContent>
    </Card>
  );
}

export function AiAgentsView({ query }: { query?: string }) {
  const { homestead, types } = useHomestead();
  const params = new URLSearchParams(query || "");
  const routeTab = params.get("tab") || "";
  const hasSdkContext = routeTab === "sdk" || routeTab === "build" || routeTab === "backend";

  const [activeTab, setActiveTab] = useState(hasSdkContext ? "backend" : "assistants");
  const [loading, setLoading] = useState(true);
  const [connections, setConnections] = useState<any[]>([]);
  const [aiSettings, setAiSettings] = useState<any>(null);
  const [detected, setDetected] = useState<any[]>([]);

  // In-app AI form state
  const [aiMode, setAiMode] = useState("off");
  const [localUrl, setLocalUrl] = useState("http://127.0.0.1:11434");
  const [cloudKind, setCloudKind] = useState("anthropic");
  const [cloudKey, setCloudKey] = useState("");
  const [fastModel, setFastModel] = useState("");
  const [visionModel, setVisionModel] = useState("");
  const [savingAi, setSavingAi] = useState(false);

  useEffect(() => {
    if (hasSdkContext) {
      setActiveTab("backend");
    }
  }, [hasSdkContext]);

  const load = useCallback(async () => {
    const [conns, aiRes, modelsRes] = await Promise.all([
      api<{ results?: any[] }>("GET", "agent-connections").catch(() => ({ results: [] })),
      api<any>("GET", "homestead/ai-settings").catch(() => null),
      api<any>("GET", "homestead/ai-models").catch(() => ({ providers: [] })),
    ]);
    setConnections(conns.results || []);
    if (aiRes) {
      setAiSettings(aiRes);
      setAiMode(aiRes.mode || "off");
      if (aiRes.local_provider?.base_url) setLocalUrl(aiRes.local_provider.base_url);
      if (aiRes.cloud_provider?.kind) setCloudKind(aiRes.cloud_provider.kind);
      setFastModel(aiRes.tiers?.fast?.model || "");
      setVisionModel(aiRes.tiers?.vision?.model || "");
    }
    setDetected(modelsRes?.providers || []);
    setLoading(false);
  }, []);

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

  const sampleCollection = collectionNames.find((c) => c !== "users") || "tasks";
  const cliSnippet = [
    `homestead login --hub ${origin}`,
    `homestead typegen --out src/homestead.d.ts`,
    `homestead openapi --out openapi.json`,
    `homestead mcp`,
  ].join("\n");
  const sdkSnippet = [
    `import { createClient } from "@myhomestead/sdk";`,
    ``,
    `const hs = createClient({`,
    `  url: "${origin}",`,
    `  token: process.env.HOMESTEAD_TOKEN,`,
    `});`,
    ``,
    `const list = await hs.collection("${sampleCollection}").list({ maxPageSize: 25 });`,
    `const stop = hs.collection("${sampleCollection}").watch((ev) => console.log(ev.op, ev.record));`,
  ].join("\n");

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title="Integrations"
        description="Connect MCP assistants, use the SDK & CLI, and configure runtime AI providers."
      />

      <Tabs value={activeTab} onValueChange={setActiveTab} className="flex flex-col gap-4">
        <TabsList className="w-fit">
          <TabsTrigger value="assistants" className="gap-1.5">
            <Bot className="size-3.5" />
            MCP Assistants
          </TabsTrigger>
          <TabsTrigger value="backend" className="gap-1.5">
            <Code2 className="size-3.5" />
            SDK &amp; CLI
          </TabsTrigger>
          <TabsTrigger value="in-app" className="gap-1.5">
            <Cpu className="size-3.5" />
            AI Runtime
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
                  Local clients (Claude Code, Claude Desktop, Cursor) work right away on localhost.
                  For cloud web assistants like claude.ai or chatgpt.com, expose this server behind
                  an HTTPS reverse proxy or tunnel and pass{" "}
                  <code className="font-mono">--origin https://your-domain</code>.
                </p>
              )}
            </CardContent>
          </Card>

          <div className="space-y-3">
            <h2 className="text-sm font-semibold text-foreground">
              Connected assistants &amp; apps ({connections.length})
            </h2>
            {connections.length === 0 ? (
              <Card className="border-dashed">
                <CardContent className="py-8 text-center text-sm text-muted-foreground">
                  No assistants connected yet.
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

        {/* Tab 2: SDK & CLI */}
        <TabsContent value="backend" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Client SDK, OpenAPI &amp; CLI</CardTitle>
              <CardDescription>
                Generate live TypeScript types, inspect the OpenAPI 3.1 schema, or connect external apps and Pull Workers.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-4">
              <div className="flex flex-wrap gap-2">
                <Button asChild variant="outline">
                  <a href="/v1/openapi.json" target="_blank" rel="noreferrer">
                    <ExternalLink className="mr-1.5 size-4" />
                    Open live OpenAPI 3.1
                  </a>
                </Button>
                <Button asChild variant="outline">
                  <a href="/v1/types:typescript" target="_blank" rel="noreferrer">
                    <ExternalLink className="mr-1.5 size-4" />
                    Open live homestead.d.ts
                  </a>
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => copyText(cliSnippet, "CLI commands copied")}
                >
                  <Copy className="mr-1.5 size-4" />
                  Copy CLI commands
                </Button>
                <Button
                  type="button"
                  variant="outline"
                  onClick={() => copyText(sdkSnippet, "SDK snippet copied")}
                >
                  <Copy className="mr-1.5 size-4" />
                  Copy SDK snippet
                </Button>
              </div>

              <div className="space-y-1.5">
                <Label className="text-xs text-muted-foreground">CLI setup &amp; codegen</Label>
                <pre className="overflow-x-auto rounded-lg border border-border bg-muted/40 p-3 font-mono text-xs text-foreground">
                  {cliSnippet}
                </pre>
              </div>

              <div className="space-y-1.5">
                <Label className="text-xs text-muted-foreground">JavaScript / TypeScript SDK</Label>
                <pre className="overflow-x-auto rounded-lg border border-border bg-muted/40 p-3 font-mono text-xs text-foreground">
                  {sdkSnippet}
                </pre>
              </div>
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

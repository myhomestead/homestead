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
  Sparkles,
  Trash2,
} from "lucide-react";
import { toast } from "sonner";
import { api } from "@/lib/api";
import { title, when } from "@/lib/format";
import { useHomestead } from "../context/HomesteadContext";
import { promptForAgentTask } from "../components/WishForAppCard";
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
import { Textarea } from "@/components/ui/textarea";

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
  const writes = new Set<string>(conn.write_scopes || []);
  const proposes = new Set<string>(conn.propose_scopes || []);
  for (const c of collections) {
    if (writes.has(`${c}:write`)) out[c] = "write";
    else if (proposes.has(c)) out[c] = "propose";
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
                    <SelectItem value="propose">Read &amp; propose</SelectItem>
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

export function AiAgentsView({
  query,
  fromStudio = false,
}: {
  query?: string;
  fromStudio?: boolean;
}) {
  const { homestead, types } = useHomestead();
  const [loading, setLoading] = useState(true);
  const [activeTab, setActiveTab] = useState("assistants");
  const [connections, setConnections] = useState<any[]>([]);
  const [tasks, setTasks] = useState<any[]>([]);
  const [aiSettings, setAiSettings] = useState<any>(null);
  const [detected, setDetected] = useState<any[]>([]);
  const [backendKit, setBackendKit] = useState<any>(null);

  // In-app AI form state
  const [aiMode, setAiMode] = useState("off");
  const [localUrl, setLocalUrl] = useState("http://127.0.0.1:11434");
  const [cloudKind, setCloudKind] = useState("anthropic");
  const [cloudKey, setCloudKey] = useState("");
  const [fastModel, setFastModel] = useState("");
  const [visionModel, setVisionModel] = useState("");
  const [savingAi, setSavingAi] = useState(false);

  // Agent task form state
  const [taskKind, setTaskKind] = useState("build_app");
  const [taskTitle, setTaskTitle] = useState("");
  const [taskDetail, setTaskDetail] = useState("");

  useEffect(() => {
    const params = new URLSearchParams(query || "");
    const tabParam = params.get("tab");
    const mode = params.get("mode");
    const app = params.get("app");
    const prompt = params.get("prompt");
    if (tabParam && ["assistants", "backend", "in-app", "requests"].includes(tabParam)) {
      setActiveTab(tabParam);
    } else if (fromStudio || mode || app || prompt) {
      setActiveTab("requests");
    }
    if (mode === "change" || mode === "fix") {
      setTaskKind("improve_app");
      if (app) {
        setTaskTitle(mode === "fix" ? `Fix ${app}` : `Customize ${app}`);
      }
    } else if (mode === "new") {
      setTaskKind("build_app");
      if (app) setTaskTitle(`Build ${app}`);
    }
    if (prompt) {
      setTaskDetail(prompt);
    }
  }, [query, fromStudio]);

  const load = useCallback(async () => {
    const [conns, tasksRes, aiRes, modelsRes, kitRes] = await Promise.all([
      api<{ results?: any[] }>("GET", "agent-connections").catch(() => ({ results: [] })),
      api<any>("GET", "agent-tasks").catch(() => ({ agent_tasks: [] })),
      api<any>("GET", "homestead/ai-settings").catch(() => null),
      api<any>("GET", "homestead/ai-models").catch(() => ({ providers: [] })),
      api<any>("GET", "homestead/backend-prompt").catch(() => null),
    ]);
    setConnections(conns.results || []);
    const allTasks = Array.isArray(tasksRes?.agent_tasks)
      ? tasksRes.agent_tasks
      : tasksRes?.results || [];
    setTasks(allTasks.filter((t: any) => t.state === "open" || t.state === "claimed"));
    if (aiRes) {
      setAiSettings(aiRes);
      setAiMode(aiRes.mode || "off");
      if (aiRes.local_provider?.base_url) setLocalUrl(aiRes.local_provider.base_url);
      if (aiRes.cloud_provider?.kind) setCloudKind(aiRes.cloud_provider.kind);
      setFastModel(aiRes.tiers?.fast?.model || "");
      setVisionModel(aiRes.tiers?.vision?.model || "");
    }
    setDetected(modelsRes?.providers || []);
    setBackendKit(kitRes);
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
      const fastProvider = aiMode === "cloud" ? "cloud" : "local";
      const smartVisionProvider = aiMode === "cloud" || aiMode === "hybrid" ? "cloud" : "local";
      const payload: Record<string, unknown> = {
        mode: aiMode,
        local_provider: {
          kind: localUrl.includes("1234") ? "lm_studio" : "ollama",
          base_url: localUrl.trim(),
        },
        tiers: {
          fast: { provider: fastProvider, model: fastModel.trim() },
          smart: { provider: smartVisionProvider, model: fastModel.trim() },
          vision: { provider: smartVisionProvider, model: (visionModel || fastModel).trim() },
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

  const createTask = async () => {
    if (!taskTitle.trim()) return;
    try {
      const t = await api("POST", "agent-tasks", {
        kind: taskKind,
        title: taskTitle.trim(),
        detail: taskDetail.trim(),
        context: {},
      });
      setTaskTitle("");
      setTaskDetail("");
      toast.success("Added request to your assistant queue");
      await copyText(promptForAgentTask(t), "Request added & prompt copied");
      await load();
    } catch (err: any) {
      toast.error(err?.message || "Could not create request");
    }
  };

  if (loading) {
    return (
      <div className="space-y-4">
        <Skeleton className="h-10 w-64" />
        <Skeleton className="h-48 w-full rounded-xl" />
      </div>
    );
  }

  return (
    <div className="space-y-6">
      <PageHeader
        title="AI & Agents"
        description="Connect Claude, ChatGPT, Cursor, or Gemini to your household data over MCP, use Homestead as a personal backend, and configure local-first in-app AI."
      />

      <Tabs value={activeTab} onValueChange={setActiveTab} className="space-y-4">
        <TabsList>
          <TabsTrigger value="assistants" className="gap-1.5">
            <Bot className="size-3.5" />
            Assistants (MCP)
          </TabsTrigger>
          <TabsTrigger value="backend" className="gap-1.5">
            <Code2 className="size-3.5" />
            Personal Backend Kit
          </TabsTrigger>
          <TabsTrigger value="in-app" className="gap-1.5">
            <Cpu className="size-3.5" />
            In-App AI
          </TabsTrigger>
          <TabsTrigger value="requests" className="gap-1.5">
            <Sparkles className="size-3.5" />
            Requests ({tasks.length})
          </TabsTrigger>
        </TabsList>

        {/* Tab 1: Connected AI Assistants */}
        <TabsContent value="assistants" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Connect an AI Assistant</CardTitle>
              <CardDescription>
                Plug Claude Desktop, Claude Code, ChatGPT, Gemini, or Cursor into your Homestead.
                Grant persistent per-collection Read, Direct Write, or Propose-Only permissions —
                plus sandboxed App Builder tools.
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
                  For cloud web assistants like claude.ai or chatgpt.com, turn on{" "}
                  <a href="#/front-door" className="text-primary underline">
                    Cloudflare Tunnel
                  </a>{" "}
                  under Remote Access.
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
                  No assistants connected yet. Add <code>{mcpUrl}</code> in Claude, Cursor, or
                  ChatGPT to sign in with OAuth.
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

        {/* Tab 2: Personal Backend DX Kit */}
        <TabsContent value="backend" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Use Homestead as Your Personal Backend</CardTitle>
              <CardDescription>
                Stop spinning up a new database, auth system, and hosting stack every time you build
                a personal tool. Paste your live Homestead schema prompt into Claude Code, Cursor,
                Codex, or Lovable — and deploy straight into your Homestead.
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
                  CLI quickstart (Vite + React + Tailwind or vanilla JS)
                </Label>
                <pre className="overflow-x-auto rounded-lg border border-border bg-muted/40 p-3 font-mono text-xs text-foreground">
{`homestead login --hub ${origin}
homestead new my-app --template react
cd my-app && npm install && npm run build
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
                Powers automatic Inbox routing, receipt/document OCR, recipe extraction, and aisle
                sorting — while keeping apps 100% network-isolated with per-app Local-Only locks.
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

        {/* Tab 4: Agent Requests Queue (replaces embedded App Studio) */}
        <TabsContent value="requests" className="space-y-4">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Build or Remix with Your Assistant</CardTitle>
              <CardDescription>
                Queue a request for a new app, tweak, or schema mesh — then hand it to Claude,
                ChatGPT, Cursor, or Gemini over MCP. Everything arrives safely in Proposals with
                1-click Undo.
              </CardDescription>
            </CardHeader>
            <CardContent className="space-y-3">
              <div className="grid gap-3 sm:grid-cols-2">
                <div className="space-y-1.5">
                  <Label>Request type</Label>
                  <Select value={taskKind} onValueChange={setTaskKind}>
                    <SelectTrigger>
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="build_app">Build a new app</SelectItem>
                      <SelectItem value="change_app">Tweak an existing app</SelectItem>
                      <SelectItem value="remix_app">Remix a starter app</SelectItem>
                      <SelectItem value="mesh_schemas">Mesh two apps together</SelectItem>
                      <SelectItem value="custom">Custom request</SelectItem>
                    </SelectContent>
                  </Select>
                </div>
                <div className="space-y-1.5">
                  <Label>What do you want?</Label>
                  <Input
                    value={taskTitle}
                    onChange={(e) => setTaskTitle(e.target.value)}
                    placeholder="e.g. Track car maintenance & oil changes"
                  />
                </div>
              </div>
              <Textarea
                value={taskDetail}
                onChange={(e) => setTaskDetail(e.target.value)}
                rows={2}
                placeholder="Optional notes on fields, views, or existing collections to connect…"
              />
              <Button type="button" onClick={createTask} disabled={!taskTitle.trim()}>
                <Sparkles className="mr-1.5 size-4" />
                Add request &amp; copy prompt
              </Button>
            </CardContent>
          </Card>

          {tasks.length > 0 && (
            <div className="space-y-2">
              {tasks.map((t) => (
                <div
                  key={t.id}
                  className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-border bg-card p-3.5 text-sm"
                >
                  <div className="min-w-0">
                    <div className="font-medium text-foreground">{t.title}</div>
                    {t.detail && <p className="text-xs text-muted-foreground">{t.detail}</p>}
                  </div>
                  <div className="flex items-center gap-2">
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onClick={() => copyText(promptForAgentTask(t), "Prompt copied")}
                    >
                      <Copy className="mr-1.5 size-3.5" />
                      Copy prompt
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={async () => {
                        await api("POST", `agent-tasks/${encodeURIComponent(t.id)}:dismiss`, {});
                        await load();
                      }}
                    >
                      Dismiss
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </TabsContent>
      </Tabs>
    </div>
  );
}
